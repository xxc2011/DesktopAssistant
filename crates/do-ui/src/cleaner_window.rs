//! Standalone, on-demand modular "电脑清理大师" (PC Cleaner Master) window.
//!
//! Lifecycle:
//! - Zero initialization cost at app startup (not loaded until the user clicks an entry point).
//! - Runs on its own Win32 UI thread; clicking again focuses the existing window.
//! - On close (`×` / `Esc` / `WM_CLOSE`), destroys the HWND, drops all state/buffers/D2D surfaces,
//!   and invokes `do_search::mem_trim::trim_working_set()` to release memory back to Windows.

use crate::d2d::{FontWeight, HwndSurface, Painter, TextAlign};
use crate::dialogs;
use crate::overlay_widgets::RectF;
use do_core::diagnostics;
use do_core::i18n::tr;
use do_core::native::{
    open_in_explorer_select, recycle_delete, screen_size, shell_open, show_shell_context_menu,
    to_wide, try_force_foreground,
};
use do_core::palette::{Palette, Rgba};
use do_core::screenshot::copy_text_to_clipboard;
use do_services::cleaner::{
    self, ChatMigrationItem, CleanReport, CleanerCategory, CleanerItem, DriveSpaceSnapshot,
    MigrationOutcome, ReportKind, RiskLevel, SavedReportMeta,
};
use do_services::space_scanner::{SpaceAnalysisView, SpaceTree};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::thread;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, ClientToScreen, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, IsWindow, LoadCursorW, PostMessageW, RegisterClassW, SetCursor,
    SetWindowLongPtrW, ShowWindow, TranslateMessage, CS_DBLCLKS, GWLP_USERDATA, HMENU, IDC_ARROW,
    IDC_HAND, MSG, SW_RESTORE, SW_SHOW, WM_APP, WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WNDCLASSW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
    WS_OVERLAPPEDWINDOW,
};

const WM_CLEANER_SCAN_DONE: u32 = WM_APP + 601;
const WM_CLEANER_CLEAN_DONE: u32 = WM_APP + 602;
const WM_CLEANER_PROGRESS: u32 = WM_APP + 603;
const WM_CLEANER_WIZ_DONE: u32 = WM_APP + 604;
const WM_CLEANER_CHAT_SCAN_DONE: u32 = WM_APP + 605;
const WM_CLEANER_MIGRATE_DONE: u32 = WM_APP + 606;

static CLEANER_HWND: AtomicIsize = AtomicIsize::new(0);
static CLEANER_LAUNCHING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainTab {
    JunkClean,
    SpaceAnalysis,
    ChatMigrate,
    Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatFilter {
    All,
    WindowsSystem,
    Browsers,
    SocialOffice,
    DevGames,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpaceSubMode {
    Tree,
    BigFiles,
}

struct CleanerState {
    hwnd: HWND,
    surface: Option<HwndSurface>,
    pal: Palette,
    width: f32,
    height: f32,
    done: bool,

    tab: MainTab,
    cat_filter: CatFilter,
    drives: Vec<DriveSpaceSnapshot>,
    items: Vec<CleanerItem>,
    selected_item_idx: Option<usize>,
    junk_scroll: f32,
    detail_targets_scroll: f32,
    detail_targets_max_scroll: f32,
    detail_targets_area: RectF,

    // Async worker mailboxes
    busy_scanning: bool,
    busy_cleaning: bool,
    busy_migrating: bool,
    scan_done_count: usize,
    scan_total_count: usize,
    status_text: String,
    pending_progress: Arc<Mutex<(usize, usize, String)>>,
    pending_item_updates: Arc<Mutex<Vec<(usize, u64, u64)>>>,
    pending_scan: Arc<Mutex<Option<Vec<CleanerItem>>>>,
    pending_clean: Arc<Mutex<Option<(Vec<CleanerItem>, CleanReport)>>>,
    pending_space_tree: Arc<Mutex<Option<(String, SpaceTree)>>>,
    pending_space_prog: Arc<Mutex<String>>,
    pending_chat_scan: Arc<Mutex<Option<Vec<ChatMigrationItem>>>>,
    pending_migrate: Arc<Mutex<Option<Result<MigrationOutcome, String>>>>,

    // Zero-exclusion Space Analysis state (per-session cache, freed on close)
    wiz_mode: SpaceSubMode,
    space_scope: String, // e.g., "C:\\", "D:\\", or "ALL"
    wiz_root: Option<String>,
    space_cache: HashMap<String, SpaceTree>,
    space_cancel: Arc<AtomicBool>,
    space_prog_text: String,
    wiz: SpaceAnalysisView,
    wiz_selected_idx: Option<usize>,
    wiz_scroll: f32,
    wiz_loading: bool,

    // Chat data migration state
    chat_items: Vec<ChatMigrationItem>,
    chat_selected_idx: Option<usize>,
    chat_scanning: bool,
    chat_scroll: f32,

    // Persistent Report history + active report
    saved_reports: Vec<SavedReportMeta>,
    active_report_id: String,
    last_report: Option<CleanReport>,
    report_scroll: f32,
    history_scroll: f32,
    history_area: RectF,

    // Main list scrollbar drag state
    sb_track: RectF,
    sb_thumb: RectF,
    sb_max_scroll: f32,
    sb_dragging: Option<f32>,

    // Hit-test targets rebuilt each paint
    clicks: Vec<(String, RectF)>,
    hover_cmd: String,
}

/// Opens the modular "电脑清理大师" window on demand, or focuses it if already open.
pub fn open_or_focus(pal: Palette) {
    let existing = CLEANER_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        let hwnd = HWND(existing as *mut _);
        unsafe {
            if IsWindow(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                try_force_foreground(hwnd);
                return;
            }
        }
        CLEANER_HWND.store(0, Ordering::SeqCst);
    }
    if CLEANER_LAUNCHING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    let _ = thread::Builder::new()
        .name("cleaner-module".to_string())
        .spawn(move || {
            run_cleaner_window_thread(pal);
            CLEANER_HWND.store(0, Ordering::SeqCst);
            CLEANER_LAUNCHING.store(false, Ordering::SeqCst);
        });
}

fn run_cleaner_window_thread(pal: Palette) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DeskHelpCleanerMasterWnd");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(cleaner_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let (sw, sh) = screen_size();
        let dpi_guess = crate::d2d::effective_scale(HWND::default()).max(1.0);
        let w = ((1180.0 * dpi_guess).round() as i32).min(sw - 40).max(900);
        let h = ((760.0 * dpi_guess).round() as i32).min(sh - 60).max(600);
        let x = (sw - w) / 2;
        let y = (sh - h) / 2;

        let initial_items = cleaner::build_catalog(cleaner::find_common_dirs_by_names);
        let total_items = initial_items.len();

        // Load previously saved reports from disk
        let saved_reports = cleaner::list_saved_reports();
        let (last_report, active_report_id) = if let Some(first) = saved_reports.first() {
            (
                cleaner::load_saved_report(&first.file_path).ok(),
                first.id.clone(),
            )
        } else {
            (None, String::new())
        };

        let drives = cleaner::snapshot_fixed_drives();
        let default_scope = drives
            .iter()
            .find(|d| d.drive.eq_ignore_ascii_case("C:\\"))
            .or_else(|| drives.first())
            .map(|d| d.drive.clone())
            .unwrap_or_else(|| "C:\\".to_string());

        let mut st = Box::new(CleanerState {
            hwnd: HWND::default(),
            surface: None,
            pal,
            width: (w as f32) / dpi_guess,
            height: (h as f32) / dpi_guess,
            done: false,
            tab: MainTab::JunkClean,
            cat_filter: CatFilter::All,
            drives,
            items: initial_items,
            selected_item_idx: Some(0),
            junk_scroll: 0.0,
            detail_targets_scroll: 0.0,
            detail_targets_max_scroll: 0.0,
            detail_targets_area: RectF::new(0.0, 0.0, 0.0, 0.0),
            busy_scanning: false,
            busy_cleaning: false,
            busy_migrating: false,
            scan_done_count: 0,
            scan_total_count: total_items,
            status_text: "正在扫描系统与常用软件可清理空间…".to_string(),
            pending_progress: Arc::new(Mutex::new((0, total_items, String::new()))),
            pending_item_updates: Arc::new(Mutex::new(Vec::new())),
            pending_scan: Arc::new(Mutex::new(None)),
            pending_clean: Arc::new(Mutex::new(None)),
            pending_space_tree: Arc::new(Mutex::new(None)),
            pending_space_prog: Arc::new(Mutex::new(String::new())),
            pending_chat_scan: Arc::new(Mutex::new(None)),
            pending_migrate: Arc::new(Mutex::new(None)),
            wiz_mode: SpaceSubMode::Tree,
            space_scope: default_scope,
            wiz_root: None,
            space_cache: HashMap::new(),
            space_cancel: Arc::new(AtomicBool::new(false)),
            space_prog_text: String::new(),
            wiz: SpaceAnalysisView::default(),
            wiz_selected_idx: None,
            wiz_scroll: 0.0,
            wiz_loading: false,
            chat_items: Vec::new(),
            chat_selected_idx: None,
            chat_scanning: false,
            chat_scroll: 0.0,
            saved_reports,
            active_report_id,
            last_report,
            report_scroll: 0.0,
            history_scroll: 0.0,
            history_area: RectF::new(0.0, 0.0, 0.0, 0.0),
            sb_track: RectF::new(0.0, 0.0, 0.0, 0.0),
            sb_thumb: RectF::new(0.0, 0.0, 0.0, 0.0),
            sb_max_scroll: 0.0,
            sb_dragging: None,
            clicks: Vec::new(),
            hover_cmd: String::new(),
        });
        let st_ptr = &mut *st as *mut CleanerState;

        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide(tr("电脑清理大师 · 桌面助手（按需模块化引擎）", "PC Cleaner Master · Desktop Assistant")).as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_MINIMIZEBOX | WS_MAXIMIZEBOX,
            x,
            y,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) else {
            return;
        };
        crate::menu::apply_window_app_icon(hwnd);

        CLEANER_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        CLEANER_LAUNCHING.store(false, Ordering::SeqCst);

        let mut rc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let cw = (rc.right - rc.left).max(1) as u32;
        let ch = (rc.bottom - rc.top).max(1) as u32;
        let sc = crate::d2d::effective_scale(hwnd);
        st.hwnd = hwnd;
        st.width = (cw as f32) / sc;
        st.height = (ch as f32) / sc;
        st.surface = HwndSurface::new(hwnd, cw, ch).ok();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        start_scan_async(&mut st);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        st.space_cancel.store(true, Ordering::SeqCst);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
}

fn start_scan_async(st: &mut CleanerState) {
    if st.busy_scanning || st.busy_cleaning || st.busy_migrating {
        return;
    }
    st.busy_scanning = true;
    st.scan_done_count = 0;
    for it in &mut st.items {
        it.scanned = false;
        it.scanned_bytes = 0;
        it.scanned_files = 0;
    }
    st.scan_total_count = st.items.len();
    st.status_text = "正在扫描系统与常用软件缓存（逐项实时更新预计释放大小）…".to_string();
    let hwnd_raw = st.hwnd.0 as isize;
    let prog_slot = st.pending_progress.clone();
    let upd_slot = st.pending_item_updates.clone();
    let res_slot = st.pending_scan.clone();
    let prev_checked: Vec<(&'static str, bool)> =
        st.items.iter().map(|i| (i.id, i.checked)).collect();

    thread::spawn(move || {
        let mut items = cleaner::build_catalog(cleaner::find_common_dirs_by_names);
        if !prev_checked.is_empty() {
            for it in &mut items {
                if let Some((_, c)) = prev_checked.iter().find(|(id, _)| *id == it.id) {
                    it.checked = *c;
                }
            }
        }
        let total = items.len();
        for (i, it) in items.iter_mut().enumerate() {
            *prog_slot.lock() = (i, total, format!("正在扫描 ({}/{})：{}", i + 1, total, it.name));
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLEANER_PROGRESS, WPARAM(0), LPARAM(0));
            }
            cleaner::scan_item(it);
            upd_slot.lock().push((i, it.scanned_bytes, it.scanned_files));
            *prog_slot.lock() = (i + 1, total, format!("已扫描 ({}/{})：{}", i + 1, total, it.name));
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLEANER_PROGRESS, WPARAM(0), LPARAM(0));
            }
        }
        *res_slot.lock() = Some(items);
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLEANER_SCAN_DONE, WPARAM(0), LPARAM(0));
        }
    });
}

fn refresh_space_view_from_cache(st: &mut CleanerState, dir_path: Option<String>) {
    st.wiz_root = dir_path.clone();
    st.wiz_scroll = 0.0;
    st.wiz_selected_idx = None;
    if let Some(tree) = st.space_cache.get(&st.space_scope) {
        st.wiz = tree.build_view(dir_path.as_deref(), 50);
        st.wiz_loading = false;
    }
}

fn start_space_scan_async(st: &mut CleanerState, scope: String, force_rescan: bool) {
    st.space_scope = scope.clone();
    st.wiz_root = None;
    st.wiz_scroll = 0.0;
    st.wiz_selected_idx = None;

    if !force_rescan && st.space_cache.contains_key(&scope) {
        refresh_space_view_from_cache(st, None);
        return;
    }

    // Cancel any previous in-flight space scan and start a fresh token
    st.space_cancel.store(true, Ordering::SeqCst);
    let cancel = Arc::new(AtomicBool::new(false));
    st.space_cancel = cancel.clone();

    let roots: Vec<String> = if scope == "ALL" {
        st.drives.iter().map(|d| d.drive.clone()).collect()
    } else {
        vec![scope.clone()]
    };
    let label = if scope == "ALL" {
        "全部磁盘".to_string()
    } else {
        scope.clone()
    };

    st.wiz_loading = true;
    st.space_prog_text = format!("正在无排除全量扫描 {}（包含系统、隐藏与所有目录）…", label);
    let hwnd_raw = st.hwnd.0 as isize;
    let tree_slot = st.pending_space_tree.clone();
    let prog_slot = st.pending_space_prog.clone();
    let label_c = label.clone();

    thread::spawn(move || {
        let tree = SpaceTree::scan_roots(label_c.clone(), &roots, &cancel, |files, bytes| {
            *prog_slot.lock() = format!(
                "{} {} … {} {} · {}",
                tr("正在全量扫描", "Full scan:"),
                do_core::i18n::t(&label_c),
                files,
                tr("个文件", "files"),
                cleaner::format_bytes(bytes)
            );
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLEANER_PROGRESS, WPARAM(0), LPARAM(0));
            }
        });
        if !cancel.load(Ordering::Relaxed) {
            *tree_slot.lock() = Some((scope, tree));
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLEANER_WIZ_DONE, WPARAM(0), LPARAM(0));
            }
        }
    });
}

fn start_chat_scan_async(st: &mut CleanerState) {
    if st.chat_scanning || st.busy_migrating {
        return;
    }
    st.chat_scanning = true;
    st.status_text = "正在全盘定位微信、企业微信、QQ、飞书、钉钉数据目录并统计占用…".to_string();
    let hwnd_raw = st.hwnd.0 as isize;
    let slot = st.pending_chat_scan.clone();
    thread::spawn(move || {
        let list = cleaner::detect_chat_migrations(cleaner::find_common_dirs_by_names);
        *slot.lock() = Some(list);
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut _),
                WM_CLEANER_CHAT_SCAN_DONE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

fn start_chat_migration(st: &mut CleanerState) {
    if st.busy_migrating || st.busy_cleaning || st.chat_scanning {
        return;
    }
    let Some(idx) = st.chat_selected_idx else {
        dialogs::msg_info("提示", "请先在左侧选中一个需要迁移的聊天软件数据目录。");
        return;
    };
    let Some(item) = st.chat_items.get(idx).cloned() else {
        return;
    };
    if item.already_migrated_to.is_some() {
        dialogs::msg_info("已完成迁移", "该目录已通过安全目录联接迁移至其他分区，无需重复迁移。");
        return;
    }
    if item.is_running {
        dialogs::msg_warn(
            "请先退出聊天软件",
            &format!(
                "检测到 {} 正在运行！\n\n为确保聊天数据库与图片/视频/文档 100% 完整无损，请先彻底退出 {}（包括右下角托盘图标），然后点击「重新扫描」再执行一键迁移。",
                item.app_name, item.app_name
            ),
        );
        return;
    }

    let Some(dest_parent) = dialogs::pick_folder_dialog_owned(
        st.hwnd,
        &format!("选择 {} 数据迁移目标文件夹（建议选 D: / E: / F: 等非系统盘）", item.app_name),
    ) else {
        return;
    };

    let folder_name = item
        .source_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("ChatData");
    let dest_preview = dest_parent.join(folder_name);
    let confirm_msg = format!(
        "即将执行【一键安全无缝迁移】：\n\n\
         • 软件：{}\n\
         • 原位置：{}\n\
         • 目标位置：{}\n\
         • 数据量：{}（{} 个文件）\n\n\
         迁移流程：先完整复制并校验全部文件 → 创建系统目录联接无缝接管 → 验证通过后再释放原盘旧备份。过程中若发生任何异常会自动回滚，绝不丢失数据。\n\n\
         确认开始迁移吗？",
        item.app_name,
        item.source_path.display(),
        dest_preview.display(),
        cleaner::format_bytes(item.bytes),
        item.files
    );
    if !dialogs::ask_yes_no("确认一键安全迁移聊天数据", &confirm_msg) {
        return;
    }

    st.busy_migrating = true;
    st.status_text = format!("正在安全迁移 {} 数据到 {}…", item.app_name, dest_preview.display());
    let hwnd_raw = st.hwnd.0 as isize;
    let prog_slot = st.pending_progress.clone();
    let res_slot = st.pending_migrate.clone();

    thread::spawn(move || {
        let res = cleaner::migrate_chat_folder(&item, &dest_parent, |txt| {
            *prog_slot.lock() = (1, 2, txt);
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLEANER_PROGRESS, WPARAM(0), LPARAM(0));
            }
        })
        .map_err(|e| e.to_string());
        *res_slot.lock() = Some(res);
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut _),
                WM_CLEANER_MIGRATE_DONE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

fn start_clean_with_confirmation(st: &mut CleanerState) {
    if st.busy_scanning || st.busy_cleaning || st.busy_migrating {
        return;
    }
    let checked: Vec<&CleanerItem> = st.items.iter().filter(|i| i.checked).collect();
    if checked.is_empty() {
        dialogs::msg_info("提示", "请先勾选至少一项需要清理的项目。");
        return;
    }

    let total_est: u64 = checked.iter().map(|i| i.scanned_bytes).sum();
    let risky: Vec<&&CleanerItem> = checked
        .iter()
        .filter(|i| matches!(i.risk, RiskLevel::High | RiskLevel::Caution))
        .collect();

    if !risky.is_empty() {
        let has_high = risky.iter().any(|i| i.risk == RiskLevel::High);
        let title = if has_high {
            "⚠ 高危数据清理警告 — 请务必确认后果！"
        } else {
            "⚠ 谨慎清理项目确认 — 请阅读后果"
        };
        let mut msg = format!(
            "您勾选了 {} 项清理任务（预计释放 {}），其中包含以下 {} 项需注意后果的项目：\n\n",
            checked.len(),
            cleaner::format_bytes(total_est),
            risky.len()
        );
        for item in risky {
            let tag = if item.risk == RiskLevel::High { "【高危】" } else { "【谨慎】" };
            msg.push_str(&format!(
                "{} {}（{}）\n  后果：{}\n\n",
                tag,
                item.name,
                cleaner::format_bytes(item.scanned_bytes),
                item.consequence
            ));
        }
        msg.push_str("确认已了解上述后果并继续执行清理吗？");
        if !dialogs::ask_yes_no(title, &msg) {
            return;
        }
    } else {
        let msg = format!(
            "准备清理 {} 项安全推荐项目，预计释放 {} 空间。\n清理完成后将自动生成并长期保存清理结果报表，是否立即开始？",
            checked.len(),
            cleaner::format_bytes(total_est)
        );
        if !dialogs::ask_yes_no("确认开始清理", &msg) {
            return;
        }
    }

    st.busy_cleaning = true;
    let needs_elev = !diagnostics::is_elevated()
        && st.items.iter().any(|i| i.checked && i.needs_admin);
    st.status_text = if needs_elev {
        "正在拉起独立管理员清理进程（主程序无需重启）…".to_string()
    } else {
        "正在安全执行清理，请稍候…".to_string()
    };
    let hwnd_raw = st.hwnd.0 as isize;
    let prog_slot = st.pending_progress.clone();
    let res_slot = st.pending_clean.clone();
    let mut items_clone = st.items.clone();

    thread::spawn(move || {
        if needs_elev {
            let ids_csv: String = items_clone
                .iter()
                .filter(|i| i.checked)
                .map(|i| i.id)
                .collect::<Vec<_>>()
                .join(",");
            let tmp_rep = std::env::temp_dir().join(format!(
                "da_elev_clean_{}.json",
                chrono::Local::now().format("%Y%m%d_%H%M%S_%3f")
            ));
            let args = format!(
                "--cleaner-clean --ids \"{}\" --out \"{}\"",
                ids_csv,
                tmp_rep.display()
            );
            if diagnostics::run_elevated_and_wait(&args, 300_000).is_ok() && tmp_rep.is_file() {
                if let Ok(rep) = cleaner::load_saved_report(&tmp_rep) {
                    let _ = std::fs::remove_file(&tmp_rep);
                    let _ = cleaner::save_report(&rep);
                    for it in &mut items_clone {
                        if it.checked {
                            cleaner::scan_item(it);
                        }
                    }
                    *res_slot.lock() = Some((items_clone, rep));
                    unsafe {
                        let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLEANER_CLEAN_DONE, WPARAM(0), LPARAM(0));
                    }
                    return;
                }
            }
            let _ = std::fs::remove_file(&tmp_rep);
        }

        let report = cleaner::clean_checked(&mut items_clone, |done, total, name| {
            *prog_slot.lock() = (done, total, format!("正在清理 ({}/{})：{}", done, total, name));
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLEANER_PROGRESS, WPARAM(0), LPARAM(0));
            }
        });
        let _ = cleaner::save_report(&report);
        *res_slot.lock() = Some((items_clone, report));
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLEANER_CLEAN_DONE, WPARAM(0), LPARAM(0));
        }
    });
}

fn filtered_item_indices(st: &CleanerState) -> Vec<usize> {
    st.items
        .iter()
        .enumerate()
        .filter(|(_, it)| match st.cat_filter {
            CatFilter::All => true,
            CatFilter::WindowsSystem => it.category == CleanerCategory::WindowsSystem,
            CatFilter::Browsers => it.category == CleanerCategory::Browsers,
            CatFilter::SocialOffice => it.category == CleanerCategory::SocialOffice,
            CatFilter::DevGames => it.category == CleanerCategory::DevGames,
        })
        .map(|(i, _)| i)
        .collect()
}

unsafe extern "system" fn cleaner_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CleanerState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_CLOSE => {
            if st.busy_cleaning || st.busy_migrating {
                dialogs::msg_info("任务进行中", "正在执行清理或数据迁移，请等待当前任务安全完成再关闭窗口。");
                return LRESULT(0);
            }
            st.done = true;
            return LRESULT(0);
        }
        0x02E0 /* WM_DPICHANGED */ => {
            if lparam.0 != 0 {
                let suggested = *(lparam.0 as *const windows::Win32::Foundation::RECT);
                let nw = (suggested.right - suggested.left).max(480);
                let nh = (suggested.bottom - suggested.top).max(360);
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    hwnd,
                    HWND::default(),
                    suggested.left,
                    suggested.top,
                    nw,
                    nh,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                );
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_SIZE => {
            let nw = (lparam.0 & 0xFFFF) as u32;
            let nh = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if nw > 0 && nh > 0 {
                let sc = crate::d2d::effective_scale(hwnd);
                st.width = (nw as f32) / sc;
                st.height = (nh as f32) / sc;
                if let Some(ref mut surf) = st.surface {
                    surf.set_dpi(crate::d2d::effective_dpi(hwnd));
                    surf.resize(nw, nh);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_CLEANER_PROGRESS => {
            {
                let mut upds = st.pending_item_updates.lock();
                for (idx, bytes, files) in upds.drain(..) {
                    if let Some(it) = st.items.get_mut(idx) {
                        it.scanned_bytes = bytes;
                        it.scanned_files = files;
                        it.scanned = true;
                    }
                }
            }
            let (done, total, txt) = st.pending_progress.lock().clone();
            st.scan_done_count = done;
            st.scan_total_count = total.max(1);
            if !txt.is_empty() {
                st.status_text = txt;
            }
            let sp = st.pending_space_prog.lock().clone();
            if !sp.is_empty() {
                st.space_prog_text = sp;
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_CLEANER_SCAN_DONE => {
            if let Some(items) = st.pending_scan.lock().take() {
                st.items = items;
                st.drives = cleaner::snapshot_fixed_drives();
                st.scan_done_count = st.items.len();
                st.scan_total_count = st.items.len().max(1);
                if st.selected_item_idx.is_none() && !st.items.is_empty() {
                    st.selected_item_idx = Some(0);
                }
                let total_b: u64 = st.items.iter().map(|i| i.scanned_bytes).sum();
                let rec_b: u64 = st
                    .items
                    .iter()
                    .filter(|i| i.checked)
                    .map(|i| i.scanned_bytes)
                    .sum();
                st.status_text = format!(
                    "{} {} ({} {})",
                    tr("扫描完成：共发现", "Scan complete: found"),
                    cleaner::format_bytes(total_b),
                    tr("已勾选预计释放", "selected"),
                    cleaner::format_bytes(rec_b)
                );
            }
            st.busy_scanning = false;
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_CLEANER_CLEAN_DONE => {
            if let Some((items, report)) = st.pending_clean.lock().take() {
                st.items = items;
                st.drives = report.after_drives.clone();
                st.status_text = format!(
                    "{} {} ({} {}, {} {})",
                    tr("清理完成！实际释放", "Cleanup complete! Freed"),
                    cleaner::format_bytes(report.total_freed_bytes),
                    report.total_cleaned_files,
                    tr("个文件", "files"),
                    report.total_skipped_files,
                    tr("跳过", "skipped")
                );
                st.active_report_id = report.id.clone();
                st.last_report = Some(report);
                st.saved_reports = cleaner::list_saved_reports();
                st.report_scroll = 0.0;
                st.tab = MainTab::Report;
            }
            st.busy_cleaning = false;
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_CLEANER_WIZ_DONE => {
            let got = st.pending_space_tree.lock().take();
            if let Some((scope, tree)) = got {
                st.space_cache.insert(scope.clone(), tree);
                if scope == st.space_scope {
                    let cur = st.wiz_root.clone();
                    refresh_space_view_from_cache(st, cur);
                }
            }
            st.drives = cleaner::snapshot_fixed_drives();
            st.wiz_loading = false;
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_CLEANER_CHAT_SCAN_DONE => {
            if let Some(list) = st.pending_chat_scan.lock().take() {
                let cnt = list.len();
                st.chat_items = list;
                if st.chat_selected_idx.is_none() && cnt > 0 {
                    st.chat_selected_idx = Some(0);
                }
                st.status_text = format!(
                    "{} {} {}",
                    tr("已识别", "Detected"),
                    cnt,
                    tr("个聊天软件数据目录（支持微信/企业微信/QQ/飞书/钉钉/Telegram/Discord/WhatsApp/Slack/Teams）", "chat app data folder(s) ready for safe migration")
                );
            }
            st.chat_scanning = false;
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_CLEANER_MIGRATE_DONE => {
            st.busy_migrating = false;
            let res_opt = st.pending_migrate.lock().take();
            if let Some(res) = res_opt {
                match res {
                    Ok(out) => {
                        st.drives = out.report.after_drives.clone();
                        st.status_text = format!(
                            "迁移成功并已生成迁移报表！{}（{}）已无缝迁移至 {}",
                            out.app_name,
                            cleaner::format_bytes(out.migrated_bytes),
                            out.dest_path.display()
                        );
                        st.active_report_id = out.report.id.clone();
                        st.last_report = Some(out.report);
                        st.saved_reports = cleaner::list_saved_reports();
                        st.report_scroll = 0.0;
                        st.tab = MainTab::Report;
                        start_chat_scan_async(st);
                    }
                    Err(e) => {
                        st.status_text = format!("迁移中止：{}", e);
                        dialogs::msg_warn("迁移未执行或已安全回滚", &e);
                    }
                }
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            match vk {
                0x1B if !st.busy_cleaning && !st.busy_migrating => {
                    st.done = true;
                    return LRESULT(0);
                }
                0x26 => {
                    scroll_active_tab(st, -56.0);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                0x28 => {
                    scroll_active_tab(st, 56.0);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                0x21 => {
                    scroll_active_tab(st, -280.0);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                0x22 => {
                    scroll_active_tab(st, 280.0);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                0x24 => {
                    set_active_scroll(st, 0.0);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                0x23 => {
                    let max_s = st.sb_max_scroll;
                    set_active_scroll(st, max_s);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            // If hovering over the Report history sidebar, scroll history list
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            let sc = crate::d2d::effective_scale(hwnd);
            let mx = pt.x as f32 / sc;
            let my = pt.y as f32 / sc;
            if st.tab == MainTab::Report && st.history_area.contains(mx, my) {
                st.history_scroll = (st.history_scroll - delta * 60.0).max(0.0);
            } else if st.tab == MainTab::JunkClean && st.detail_targets_area.contains(mx, my) {
                st.detail_targets_scroll = (st.detail_targets_scroll - delta * 56.0)
                    .clamp(0.0, st.detail_targets_max_scroll);
            } else {
                scroll_active_tab(st, -delta * 72.0);
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) == 1 && !st.hover_cmd.is_empty() {
                if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
        }
        WM_MOUSEMOVE => {
            let sc = crate::d2d::effective_scale(hwnd);
            let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
            if let Some(grab_off) = st.sb_dragging {
                let usable = (st.sb_track.h - st.sb_thumb.h).max(1.0);
                let ratio = ((my - st.sb_track.y - grab_off) / usable).clamp(0.0, 1.0);
                set_active_scroll(st, ratio * st.sb_max_scroll);
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            let mut found = String::new();
            for (cmd, rc) in st.clicks.iter().rev() {
                if rc.contains(mx, my) {
                    found = cmd.clone();
                    break;
                }
            }
            if found != st.hover_cmd {
                st.hover_cmd = found;
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let sc = crate::d2d::effective_scale(hwnd);
            let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
            if st.sb_max_scroll > 0.0 && st.sb_track.contains(mx, my) {
                if st.sb_thumb.contains(mx, my) {
                    st.sb_dragging = Some(my - st.sb_thumb.y);
                } else {
                    let usable = (st.sb_track.h - st.sb_thumb.h).max(1.0);
                    let ratio = ((my - st.sb_track.y - st.sb_thumb.h * 0.5) / usable).clamp(0.0, 1.0);
                    set_active_scroll(st, ratio * st.sb_max_scroll);
                    st.sb_dragging = Some(st.sb_thumb.h * 0.5);
                }
                SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if st.sb_dragging.is_some() {
                st.sb_dragging = None;
                let _ = ReleaseCapture();
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            let sc = crate::d2d::effective_scale(hwnd);
            let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
            let hit = st
                .clicks
                .iter()
                .rev()
                .find(|(_, rc)| rc.contains(mx, my))
                .map(|(c, _)| c.clone());
            if let Some(cmd) = hit {
                handle_click(st, &cmd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            let sc = crate::d2d::effective_scale(hwnd);
            let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
            let hit = st
                .clicks
                .iter()
                .rev()
                .find(|(_, rc)| rc.contains(mx, my))
                .map(|(c, _)| c.clone());
            if let Some(cmd) = hit {
                handle_dblclick(st, &cmd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            // Native Windows Shell right-click menu on any file/folder in "空间分析"!
            if st.tab == MainTab::SpaceAnalysis {
                let px = (lparam.0 & 0xFFFF) as i16 as i32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let sc = crate::d2d::effective_scale(hwnd);
                let mx = px as f32 / sc;
                let my = py as f32 / sc;
                let hit = st
                    .clicks
                    .iter()
                    .rev()
                    .find(|(c, rc)| c.starts_with("wiz_row_") && rc.contains(mx, my))
                    .map(|(c, _)| c.clone());
                if let Some(cmd) = hit {
                    if let Ok(idx) = cmd[8..].parse::<usize>() {
                        st.wiz_selected_idx = Some(idx);
                        let _ = InvalidateRect(hwnd, None, false);
                        if let Some(p) = selected_wiz_path(st) {
                            let path_str = p.to_string_lossy().into_owned();
                            let mut spt = POINT { x: px, y: py };
                            let _ = ClientToScreen(hwnd, &mut spt);
                            let _ = show_shell_context_menu(&[path_str.clone()], spt.x, spt.y, &[]);
                            // Give Shell a brief moment to complete async delete/rename, then refresh immediately!
                            thread::sleep(std::time::Duration::from_millis(120));
                            if !p.exists() {
                                st.status_text = format!("已移除并即时刷新：{}", path_str);
                                if let Some(tree) = st.space_cache.get_mut(&st.space_scope) {
                                    tree.mark_deleted_path(&path_str);
                                }
                                let cur = st.wiz_root.clone();
                                refresh_space_view_from_cache(st, cur);
                                st.drives = cleaner::snapshot_fixed_drives();
                                    }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_cleaner(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn scroll_active_tab(st: &mut CleanerState, delta: f32) {
    let max_s = st.sb_max_scroll;
    let cur = match st.tab {
        MainTab::JunkClean => &mut st.junk_scroll,
        MainTab::SpaceAnalysis => &mut st.wiz_scroll,
        MainTab::ChatMigrate => &mut st.chat_scroll,
        MainTab::Report => &mut st.report_scroll,
    };
    *cur = (*cur + delta).clamp(0.0, max_s);
}

fn set_active_scroll(st: &mut CleanerState, val: f32) {
    let max_s = st.sb_max_scroll;
    let cur = match st.tab {
        MainTab::JunkClean => &mut st.junk_scroll,
        MainTab::SpaceAnalysis => &mut st.wiz_scroll,
        MainTab::ChatMigrate => &mut st.chat_scroll,
        MainTab::Report => &mut st.report_scroll,
    };
    *cur = val.clamp(0.0, max_s);
}

fn draw_scrollbar(
    p: &Painter,
    st: &mut CleanerState,
    track_x: f32,
    track_y: f32,
    track_h: f32,
    scroll_y: f32,
    content_h: f32,
    view_h: f32,
) {
    let max_scroll = (content_h - view_h).max(0.0);
    st.sb_max_scroll = max_scroll;
    if max_scroll <= 1.0 || track_h < 24.0 {
        st.sb_track = RectF::new(0.0, 0.0, 0.0, 0.0);
        st.sb_thumb = RectF::new(0.0, 0.0, 0.0, 0.0);
        return;
    }
    let track_w = 10.0;
    st.sb_track = RectF::new(track_x - 2.0, track_y, track_w + 4.0, track_h);
    p.fill_rounded_rect(
        track_x,
        track_y,
        track_w,
        track_h,
        5.0,
        st.pal.panel_border.with_alpha(70),
    );
    let thumb_h = ((view_h / content_h.max(1.0)) * track_h).clamp(28.0, track_h);
    let usable = (track_h - thumb_h).max(1.0);
    let ratio = (scroll_y / max_scroll).clamp(0.0, 1.0);
    let thumb_y = track_y + ratio * usable;
    st.sb_thumb = RectF::new(track_x - 2.0, thumb_y, track_w + 4.0, thumb_h);
    let thumb_col = if st.sb_dragging.is_some() {
        st.pal.accent
    } else {
        st.pal.text_sub.with_alpha(165)
    };
    p.fill_rounded_rect(track_x + 1.0, thumb_y, track_w - 2.0, thumb_h, 4.0, thumb_col);
}

fn handle_dblclick(st: &mut CleanerState, cmd: &str) {
    if let Some(rest) = cmd.strip_prefix("wiz_row_") {
        if let Ok(idx) = rest.parse::<usize>() {
            match st.wiz_mode {
                SpaceSubMode::Tree => {
                    if let Some(ent) = st.wiz.entries.get(idx).cloned() {
                        if ent.is_dir {
                            refresh_space_view_from_cache(st, Some(ent.path));
                        } else {
                            open_in_explorer_select(&ent.path);
                        }
                    }
                }
                SpaceSubMode::BigFiles => {
                    if let Some(f) = st.wiz.top_files.get(idx) {
                        open_in_explorer_select(&f.path);
                    }
                }
            }
        }
    }
}

fn handle_click(st: &mut CleanerState, cmd: &str) {
    match cmd {
        "tab_junk" => st.tab = MainTab::JunkClean,
        "tab_wiz" => {
            st.tab = MainTab::SpaceAnalysis;
            if !st.space_cache.contains_key(&st.space_scope) && !st.wiz_loading {
                let sc = st.space_scope.clone();
                start_space_scan_async(st, sc, false);
            }
        }
        "tab_chat" => {
            st.tab = MainTab::ChatMigrate;
            if st.chat_items.is_empty() && !st.chat_scanning {
                start_chat_scan_async(st);
            }
        }
        "tab_report" => {
            st.tab = MainTab::Report;
            let prev_checked: Vec<(String, bool)> =
                st.saved_reports.iter().map(|r| (r.id.clone(), r.checked)).collect();
            st.saved_reports = cleaner::list_saved_reports();
            for r in &mut st.saved_reports {
                if let Some((_, c)) = prev_checked.iter().find(|(id, _)| id == &r.id) {
                    r.checked = *c;
                }
            }
        }

        // Category filters
        "cat_all" => { st.cat_filter = CatFilter::All; st.junk_scroll = 0.0; st.detail_targets_scroll = 0.0; }
        "cat_sys" => { st.cat_filter = CatFilter::WindowsSystem; st.junk_scroll = 0.0; st.detail_targets_scroll = 0.0; }
        "cat_brw" => { st.cat_filter = CatFilter::Browsers; st.junk_scroll = 0.0; st.detail_targets_scroll = 0.0; }
        "cat_soc" => { st.cat_filter = CatFilter::SocialOffice; st.junk_scroll = 0.0; st.detail_targets_scroll = 0.0; }
        "cat_dev" => { st.cat_filter = CatFilter::DevGames; st.junk_scroll = 0.0; st.detail_targets_scroll = 0.0; }

        // Junk actions
        "rescan" => { st.detail_targets_scroll = 0.0; start_scan_async(st); }
        "select_recommended" => {
            for it in &mut st.items {
                it.checked = it.recommended;
            }
        }
        "select_none" => {
            for it in &mut st.items {
                it.checked = false;
            }
        }
        "clean_now" => start_clean_with_confirmation(st),
        "goto_chat_migrate" => {
            st.tab = MainTab::ChatMigrate;
            if st.chat_items.is_empty() && !st.chat_scanning {
                start_chat_scan_async(st);
            }
        }

        // Space Analysis controls (zero-exclusion real disk scanner)
        "wiz_mode_tree" => { st.wiz_mode = SpaceSubMode::Tree; st.wiz_scroll = 0.0; st.wiz_selected_idx = None; }
        "wiz_mode_files" => { st.wiz_mode = SpaceSubMode::BigFiles; st.wiz_scroll = 0.0; st.wiz_selected_idx = None; }
        "wiz_refresh" => {
            let sc = st.space_scope.clone();
            start_space_scan_async(st, sc, true);
        }
        "wiz_up" => {
            if let Some(par) = st.wiz.parent_root.clone() {
                let next = if par.is_empty() { None } else { Some(par) };
                refresh_space_view_from_cache(st, next);
            }
        }
        "wiz_drv_all" => start_space_scan_async(st, "ALL".to_string(), false),
        "wiz_open_sel" => {
            if let Some(p) = selected_wiz_path(st) {
                let s = p.to_string_lossy();
                if p.is_dir() {
                    shell_open(&s, "", "");
                } else {
                    open_in_explorer_select(&s);
                }
            }
        }
        "wiz_drill_sel" => {
            if st.wiz_mode == SpaceSubMode::Tree {
                if let Some(idx) = st.wiz_selected_idx {
                    if let Some(ent) = st.wiz.entries.get(idx).cloned() {
                        if ent.is_dir {
                            refresh_space_view_from_cache(st, Some(ent.path));
                        }
                    }
                }
            }
        }
        "wiz_recycle_sel" => {
            if let Some(p) = selected_wiz_path(st) {
                let msg = format!(
                    "确定要将以下项目移入系统回收站吗？\n\n{}\n\n（移入回收站后如有需要可在回收站中还原）",
                    p.display()
                );
                if dialogs::ask_yes_no("确认移入回收站", &msg) {
                    let ps = p.to_string_lossy().into_owned();
                    if recycle_delete(&[ps.clone()]) {
                        st.status_text = format!("已移入回收站并即时刷新：{}", ps);
                        if let Some(tree) = st.space_cache.get_mut(&st.space_scope) {
                            tree.mark_deleted_path(&ps);
                        }
                        let cur = st.wiz_root.clone();
                        refresh_space_view_from_cache(st, cur);
                        st.drives = cleaner::snapshot_fixed_drives();
                    } else {
                        dialogs::msg_warn("删除失败", "无法将该项移入回收站（可能正在被占用或权限不足）。");
                    }
                }
            }
        }

        // Chat migration actions
        "chat_rescan" => start_chat_scan_async(st),
        "chat_migrate_now" => start_chat_migration(st),
        "chat_open_dir" => {
            if let Some(it) = st.chat_selected_idx.and_then(|i| st.chat_items.get(i)) {
                let target = it.already_migrated_to.as_ref().unwrap_or(&it.source_path);
                shell_open(&target.to_string_lossy(), "", "");
            }
        }

        // Report actions & history batch delete
        "rep_sel_all" => {
            for r in &mut st.saved_reports {
                r.checked = true;
            }
        }
        "rep_sel_none" => {
            for r in &mut st.saved_reports {
                r.checked = false;
            }
        }
        "rep_batch_del" => {
            let to_del: Vec<PathBuf> = st
                .saved_reports
                .iter()
                .filter(|r| r.checked)
                .map(|r| r.file_path.clone())
                .collect();
            if to_del.is_empty() {
                dialogs::msg_info("提示", "请先勾选左侧历史报表前的复选框，再执行批量删除。");
                return;
            }
            if dialogs::ask_yes_no(
                "确认批量删除历史报表",
                &format!("确定要永久删除已勾选的 {} 份清理结果报表吗？", to_del.len()),
            ) {
                let n = cleaner::delete_saved_reports(&to_del);
                st.saved_reports = cleaner::list_saved_reports();
                if !st.saved_reports.iter().any(|r| r.id == st.active_report_id) {
                    if let Some(first) = st.saved_reports.first() {
                        st.active_report_id = first.id.clone();
                        st.last_report = cleaner::load_saved_report(&first.file_path).ok();
                    } else {
                        st.active_report_id.clear();
                        st.last_report = None;
                    }
                }
                st.status_text = format!("已批量删除 {} 份历史清理报表", n);
            }
        }
        "report_copy" => {
            if let Some(ref rep) = st.last_report {
                let md = rep.format_markdown();
                if copy_text_to_clipboard(&md).is_ok() {
                    st.status_text = tr("清理结果报表已复制到剪贴板", "Report copied to clipboard").to_string();
                }
            }
        }
        "report_export_xlsx" => {
            if let Some(ref rep) = st.last_report {
                let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
                let prefix = if rep.report_kind == ReportKind::ChatMigration {
                    tr("桌面助手-聊天数据迁移报表", "DesktopAssistant-ChatMigrationReport")
                } else {
                    tr("桌面助手-清理结果报表", "DesktopAssistant-CleanReport")
                };
                let out = do_core::desktop_model::user_desktop_dir()
                    .join(format!("{}-{}.xlsx", prefix, stamp));
                match cleaner::export_report_xlsx(rep, &out) {
                    Ok(()) => {
                        let s = out.to_string_lossy().into_owned();
                        st.status_text = format!("{}{}", tr("已导出 Excel 报表：", "Exported Excel report: "), s);
                        open_in_explorer_select(&s);
                    }
                    Err(e) => dialogs::msg_warn(tr("导出 Excel 失败", "Failed to Export Excel"), &e.to_string()),
                }
            }
        }
        "report_export_pdf" => {
            if let Some(ref rep) = st.last_report {
                let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
                let prefix = if rep.report_kind == ReportKind::ChatMigration {
                    tr("桌面助手-聊天数据迁移报表", "DesktopAssistant-ChatMigrationReport")
                } else {
                    tr("桌面助手-清理结果报表", "DesktopAssistant-CleanReport")
                };
                let out = do_core::desktop_model::user_desktop_dir()
                    .join(format!("{}-{}.pdf", prefix, stamp));
                match cleaner::export_report_pdf(rep, &out) {
                    Ok(actual) => {
                        let s = actual.to_string_lossy().into_owned();
                        st.status_text = format!("{}{}", tr("已导出 PDF 可视化报表：", "Exported PDF report: "), s);
                        open_in_explorer_select(&s);
                    }
                    Err(e) => dialogs::msg_warn(tr("导出 PDF 失败", "Failed to Export PDF"), &e.to_string()),
                }
            }
        }

        other => {
            if let Some(rest) = other.strip_prefix("chk_") {
                if let Ok(idx) = rest.parse::<usize>() {
                    if let Some(it) = st.items.get_mut(idx) {
                        it.checked = !it.checked;
                        if st.selected_item_idx != Some(idx) {
                            st.selected_item_idx = Some(idx);
                            st.detail_targets_scroll = 0.0;
                        }
                    }
                }
            } else if let Some(rest) = other.strip_prefix("row_") {
                if let Ok(idx) = rest.parse::<usize>() {
                    if st.selected_item_idx != Some(idx) {
                        st.selected_item_idx = Some(idx);
                        st.detail_targets_scroll = 0.0;
                    }
                }
            } else if let Some(rest) = other.strip_prefix("open_target_idx_") {
                if let (Ok(tidx), Some(sel)) = (rest.parse::<usize>(), st.selected_item_idx) {
                    if let Some(target) = st.items.get(sel).and_then(|it| it.targets.get(tidx)).cloned() {
                        let s = target.to_string_lossy().into_owned();
                        if target.exists() {
                            if target.is_dir() {
                                shell_open(&s, "", "");
                            } else {
                                open_in_explorer_select(&s);
                            }
                            st.status_text = format!("{}{}", tr("已打开目录：", "Opened: "), s);
                        } else if let Some(anc) = target.ancestors().skip(1).find(|p| p.exists()) {
                            let anc_s = anc.to_string_lossy().into_owned();
                            shell_open(&anc_s, "", "");
                            st.status_text = format!(
                                "{}{}",
                                tr("该目录暂未生成，已打开上级目录：", "Folder does not exist yet; opened parent: "),
                                anc_s
                            );
                        } else {
                            st.status_text = format!(
                                "{}{}",
                                tr("目录不存在且无法定位上级目录：", "Folder not found: "),
                                s
                            );
                        }
                    }
                }
            } else if let Some(rest) = other.strip_prefix("wiz_drv_") {
                if let Some(ch) = rest.chars().next() {
                    start_space_scan_async(st, format!("{}:\\", ch), false);
                }
            } else if let Some(rest) = other.strip_prefix("wiz_row_") {
                if let Ok(idx) = rest.parse::<usize>() {
                    st.wiz_selected_idx = Some(idx);
                }
            } else if let Some(rest) = other.strip_prefix("chat_row_") {
                if let Ok(idx) = rest.parse::<usize>() {
                    st.chat_selected_idx = Some(idx);
                }
            } else if let Some(rest) = other.strip_prefix("hist_chk_") {
                if let Ok(idx) = rest.parse::<usize>() {
                    if let Some(r) = st.saved_reports.get_mut(idx) {
                        r.checked = !r.checked;
                    }
                }
            } else if let Some(rest) = other.strip_prefix("hist_row_") {
                if let Ok(idx) = rest.parse::<usize>() {
                    if let Some(r) = st.saved_reports.get(idx).cloned() {
                        if let Ok(loaded) = cleaner::load_saved_report(&r.file_path) {
                            st.active_report_id = r.id;
                            st.last_report = Some(loaded);
                            st.report_scroll = 0.0;
                        }
                    }
                }
            }
        }
    }
}

fn selected_wiz_path(st: &CleanerState) -> Option<PathBuf> {
    let idx = st.wiz_selected_idx?;
    match st.wiz_mode {
        SpaceSubMode::Tree => st.wiz.entries.get(idx).map(|e| PathBuf::from(&e.path)),
        SpaceSubMode::BigFiles => st.wiz.top_files.get(idx).map(|f| PathBuf::from(&f.path)),
    }
}

// =========================================================================
// Direct2D Rendering
// =========================================================================

fn paint_cleaner(st: &mut CleanerState) {
    let Some(surf) = st.surface.take() else { return };
    st.clicks.clear();
    st.sb_max_scroll = 0.0;
    st.sb_track = RectF::new(0.0, 0.0, 0.0, 0.0);
    st.sb_thumb = RectF::new(0.0, 0.0, 0.0, 0.0);
    st.history_area = RectF::new(0.0, 0.0, 0.0, 0.0);
    st.detail_targets_area = RectF::new(0.0, 0.0, 0.0, 0.0);

    let pal = st.pal;
    let w = st.width;
    let h = st.height;

    if let Ok(rt) = surf.begin_draw(pal.panel_bg) {
        let p = Painter::new(&rt);

        // Top Header Bar (0..54)
        p.fill_rect(0.0, 0.0, w, 54.0, pal.panel_sub);
        p.draw_line(0.0, 54.0, w, 54.0, pal.panel_border, 1.0);
        p.draw_text(tr("电脑清理大师", "PC Cleaner Master"), 18.0, 8.0, 175.0, 24.0, 16.0, FontWeight::Bold, pal.text, TextAlign::Left, true, false);
        let admin_lbl = if diagnostics::is_elevated() {
            tr("管理员模式", "Administrator Mode")
        } else {
            tr("标准权限（部分系统项需管理员）", "Standard User (Some items need Admin)")
        };
        p.draw_text(admin_lbl, 18.0, 32.0, 210.0, 18.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);

        // 4 Main Tabs
        let mut tx = 228.0;
        let rep_lbl = if st.saved_reports.is_empty() {
            tr("清理结果报表", "Clean Reports").to_string()
        } else {
            format!("{} ({})", tr("清理结果报表", "Clean Reports"), st.saved_reports.len())
        };
        for (cmd, lbl, mt) in [
            ("tab_junk", tr("垃圾清理", "Junk Clean").to_string(), MainTab::JunkClean),
            ("tab_wiz", tr("空间分析", "Space Analysis").to_string(), MainTab::SpaceAnalysis),
            ("tab_chat", tr("聊天数据迁移", "Chat Migration").to_string(), MainTab::ChatMigrate),
            ("tab_report", rep_lbl, MainTab::Report),
        ] {
            let bw = lbl
                .chars()
                .map(|c| if c.is_ascii() { 7.2 } else { 11.5 })
                .sum::<f32>()
                + 24.0;
            let rc = RectF::new(tx, 12.0, bw, 30.0);
            let active = st.tab == mt;
            let bg = if active {
                pal.accent
            } else if st.hover_cmd == cmd {
                pal.panel_bg
            } else {
                Rgba::argb(0, 0, 0, 0)
            };
            if bg.a > 0 {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 7.0, bg);
            }
            p.draw_text(
                &lbl,
                rc.x,
                rc.y,
                rc.w,
                rc.h,
                12.5,
                if active { FontWeight::SemiBold } else { FontWeight::Normal },
                if active { Rgba::rgb(255, 255, 255) } else { pal.text },
                TextAlign::Center,
                true,
                false,
            );
            st.clicks.push((cmd.to_string(), rc));
            tx += bw + 8.0;
        }

        // Right-aligned C: drive live status
        if let Some(cd) = st.drives.iter().find(|d| d.drive.eq_ignore_ascii_case("C:\\")) {
            let c_txt = format!(
                "C: {} {} / {}",
                tr("可用", "Free"),
                cleaner::format_bytes(cd.free_bytes),
                cleaner::format_bytes(cd.total_bytes)
            );
            p.draw_text(&c_txt, w - 230.0, 14.0, 214.0, 26.0, 11.5, FontWeight::SemiBold, pal.accent_text, TextAlign::Right, true, false);
        }

        match st.tab {
            MainTab::JunkClean => paint_tab_junk(&p, st, w, h),
            MainTab::SpaceAnalysis => paint_tab_space(&p, st, w, h),
            MainTab::ChatMigrate => paint_tab_chat_migrate(&p, st, w, h),
            MainTab::Report => paint_tab_report(&p, st, w, h),
        }

        let _ = surf.end_draw();
    }
    st.surface = Some(surf);
}

fn draw_pill_btn(
    p: &Painter,
    st: &mut CleanerState,
    cmd: &str,
    label: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    primary: bool,
    bg_override: Option<Rgba>,
) {
    let pal = st.pal;
    let rc = RectF::new(x, y, w, h);
    let hover = st.hover_cmd == cmd;
    let bg = if let Some(c) = bg_override {
        c
    } else if primary {
        pal.accent
    } else if hover {
        pal.accent.with_alpha(38)
    } else {
        pal.panel_sub
    };
    p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, bg);
    if !primary && bg_override.is_none() {
        p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_border, 1.0, false);
    }
    let fg = if primary || bg_override.is_some() {
        Rgba::rgb(255, 255, 255)
    } else {
        pal.text
    };
    p.draw_text(
        label,
        rc.x + 4.0,
        rc.y,
        rc.w - 8.0,
        rc.h,
        11.5,
        if primary || bg_override.is_some() { FontWeight::SemiBold } else { FontWeight::Normal },
        fg,
        TextAlign::Center,
        true,
        false,
    );
    st.clicks.push((cmd.to_string(), rc));
}

fn risk_colors(risk: RiskLevel) -> (Rgba, &'static str) {
    match risk {
        RiskLevel::Safe => (Rgba::rgb(0x16, 0xA3, 0x4A), tr("安全推荐", "Safe")),
        RiskLevel::Caution => (Rgba::rgb(0xD9, 0x77, 0x06), tr("谨慎清理", "Caution")),
        RiskLevel::High => (Rgba::rgb(0xDC, 0x26, 0x26), tr("高危慎清", "High Risk")),
    }
}

fn paint_tab_junk(p: &Painter, st: &mut CleanerState, w: f32, h: f32) {
    let pal = st.pal;
    let tb_y = 62.0;

    let mut cx = 16.0;
    for (cmd, lbl, cf) in [
        ("cat_all", tr("全部项目", "All Items"), CatFilter::All),
        ("cat_sys", tr("Windows 系统", "Windows System"), CatFilter::WindowsSystem),
        ("cat_brw", tr("主流浏览器", "Browsers"), CatFilter::Browsers),
        ("cat_soc", tr("社交办公与影音", "Social & Media"), CatFilter::SocialOffice),
        ("cat_dev", tr("开发与游戏", "Dev & Games"), CatFilter::DevGames),
    ] {
        let bw = lbl
            .chars()
            .map(|c| if c.is_ascii() { 7.0 } else { 11.0 })
            .sum::<f32>()
            + 20.0;
        draw_pill_btn(p, st, cmd, lbl, cx, tb_y, bw, 28.0, st.cat_filter == cf, None);
        cx += bw + 6.0;
    }

    draw_pill_btn(p, st, "select_none", tr("全不选", "Clear"), w - 82.0, tb_y, 66.0, 28.0, false, None);
    draw_pill_btn(p, st, "select_recommended", tr("勾选安全推荐", "Select Safe"), w - 188.0, tb_y, 100.0, 28.0, false, None);
    draw_pill_btn(
        p,
        st,
        "rescan",
        if st.busy_scanning { tr("扫描中…", "Scanning…") } else { tr("重新扫描", "Rescan") },
        w - 278.0,
        tb_y,
        84.0,
        28.0,
        false,
        None,
    );

    let prog_h = if st.busy_scanning || st.busy_cleaning { 22.0 } else { 0.0 };
    if prog_h > 0.0 {
        let py = 96.0;
        let pw = w - 32.0;
        p.fill_rounded_rect(16.0, py, pw, 16.0, 4.0, pal.panel_border.with_alpha(90));
        let frac = (st.scan_done_count as f32 / st.scan_total_count.max(1) as f32).clamp(0.04, 1.0);
        p.fill_rounded_rect(16.0, py, pw * frac, 16.0, 4.0, pal.accent.with_alpha(200));
        p.draw_text(&st.status_text, 24.0, py, pw - 16.0, 16.0, 10.0, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Left, true, false);
    }

    let body_y = 98.0 + prog_h;
    let body_h = (h - body_y - 66.0).max(160.0);
    let left_w = ((w - 44.0) * 0.64).round();
    let right_x = 16.0 + left_w + 12.0;
    let right_w = (w - right_x - 16.0).max(240.0);

    p.fill_rounded_rect(16.0, body_y, left_w, body_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(16.0, body_y, left_w, body_h, 8.0, pal.panel_border, 1.0, false);

    let indices = filtered_item_indices(st);
    let row_h = 56.0;
    let max_scroll = ((indices.len() as f32) * row_h - body_h + 12.0).max(0.0);
    if st.junk_scroll > max_scroll {
        st.junk_scroll = max_scroll;
    }

    p.push_clip(17.0, body_y + 1.0, left_w - 2.0, body_h - 2.0);
    for (vis_i, &idx) in indices.iter().enumerate() {
        let ry = body_y + 6.0 + (vis_i as f32) * row_h - st.junk_scroll;
        if ry + row_h < body_y || ry > body_y + body_h {
            continue;
        }
        let it = &st.items[idx];
        let row_rc = RectF::new(22.0, ry, left_w - 26.0, row_h - 4.0);
        let selected = st.selected_item_idx == Some(idx);
        let row_cmd = format!("row_{}", idx);
        let chk_cmd = format!("chk_{}", idx);

        if selected {
            p.fill_rounded_rect(row_rc.x, row_rc.y, row_rc.w, row_rc.h, 6.0, pal.accent.with_alpha(36));
            p.stroke_rounded_rect(row_rc.x, row_rc.y, row_rc.w, row_rc.h, 6.0, pal.accent, 1.0, false);
        } else if st.hover_cmd == row_cmd || st.hover_cmd == chk_cmd {
            p.fill_rounded_rect(row_rc.x, row_rc.y, row_rc.w, row_rc.h, 6.0, pal.panel_bg);
        }

        let cb_rc = RectF::new(row_rc.x + 10.0, row_rc.y + 16.0, 20.0, 20.0);
        if it.checked {
            let (rc_col, _) = risk_colors(it.risk);
            p.fill_rounded_rect(cb_rc.x, cb_rc.y, cb_rc.w, cb_rc.h, 4.0, rc_col);
            p.draw_text("✓", cb_rc.x, cb_rc.y, cb_rc.w, cb_rc.h, 12.5, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
        } else {
            p.stroke_rounded_rect(cb_rc.x, cb_rc.y, cb_rc.w, cb_rc.h, 4.0, pal.panel_border, 1.5, false);
        }

        let (rcol, rlbl) = risk_colors(it.risk);
        let badge_x = row_rc.x + 38.0;
        let badge_w = 56.0;
        p.fill_rounded_rect(badge_x, row_rc.y + 7.0, badge_w, 18.0, 4.0, rcol.with_alpha(40));
        p.draw_text(rlbl, badge_x, row_rc.y + 7.0, badge_w, 18.0, 10.0, FontWeight::SemiBold, rcol, TextAlign::Center, true, false);

        let title_x = badge_x + badge_w + 8.0;
        let size_col_w = 116.0;
        let title_w = (row_rc.w - (title_x - row_rc.x) - size_col_w - 8.0).max(80.0);
        p.draw_text(it.display_name(), title_x, row_rc.y + 6.0, title_w, 20.0, 12.0, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
        p.draw_text(it.display_purpose(), badge_x, row_rc.y + 29.0, row_rc.w - 46.0 - size_col_w, 18.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);

        let sx = row_rc.x + row_rc.w - size_col_w - 8.0;
        let sz_txt = if !it.scanned {
            tr("扫描中…", "Scanning…").to_string()
        } else if it.id == "win_winsxs" {
            tr("按需压缩", "On Demand").to_string()
        } else {
            cleaner::format_bytes(it.scanned_bytes)
        };
        let sz_col = if it.scanned_bytes >= 500 * 1024 * 1024 {
            Rgba::rgb(0xDC, 0x26, 0x26)
        } else if it.scanned_bytes >= 50 * 1024 * 1024 {
            Rgba::rgb(0xD9, 0x77, 0x06)
        } else {
            pal.text
        };
        p.draw_text(&sz_txt, sx, row_rc.y + 7.0, size_col_w, 20.0, 12.5, FontWeight::Bold, sz_col, TextAlign::Right, true, false);
        let sub_txt = if it.id == "win_winsxs" {
            tr("系统组件引擎", "Component Store").to_string()
        } else if it.scanned {
            format!("{} {}", it.scanned_files, tr("个文件", "files"))
        } else {
            String::new()
        };
        p.draw_text(&sub_txt, sx, row_rc.y + 29.0, size_col_w, 16.0, 10.0, FontWeight::Normal, pal.text_sub, TextAlign::Right, true, false);

        let vis_top = row_rc.y.max(body_y + 2.0);
        let vis_bot = (row_rc.y + row_rc.h).min(body_y + body_h - 2.0);
        if vis_bot > vis_top {
            st.clicks.push((row_cmd, RectF::new(row_rc.x, vis_top, row_rc.w, vis_bot - vis_top)));
            st.clicks.push((chk_cmd, RectF::new(row_rc.x + 4.0, vis_top, 32.0, vis_bot - vis_top)));
        }
    }
    p.pop_clip();
    draw_scrollbar(p, st, 16.0 + left_w - 14.0, body_y + 6.0, body_h - 12.0, st.junk_scroll, (indices.len() as f32) * row_h + 12.0, body_h);

    // Right Detail Inspector
    p.fill_rounded_rect(right_x, body_y, right_w, body_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(right_x, body_y, right_w, body_h, 8.0, pal.panel_border, 1.0, false);

    if let Some(it) = st.selected_item_idx.and_then(|i| st.items.get(i)).cloned() {
        let mut dy = body_y + 14.0;
        let dx = right_x + 14.0;
        let dw = right_w - 28.0;
        let (rcol, rlbl) = risk_colors(it.risk);

        p.draw_text(it.display_name(), dx, dy, dw, 40.0, 13.5, FontWeight::Bold, pal.text, TextAlign::Left, false, true);
        dy += 44.0;
        p.draw_text(
            &format!(
                "{}{} · {}{} · {}",
                tr("分类：", "Category: "),
                it.category.label(),
                tr("参考：", "Ref: "),
                it.source_ref,
                if it.needs_admin { tr("需管理员", "Admin") } else { tr("普通权限", "Standard") }
            ),
            dx,
            dy,
            dw,
            20.0,
            10.5,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Left,
            true,
            false,
        );
        dy += 26.0;

        let banner_h = if it.risk == RiskLevel::Safe { 58.0 } else { 96.0 };
        p.fill_rounded_rect(dx, dy, dw, banner_h, 6.0, rcol.with_alpha(28));
        p.stroke_rounded_rect(dx, dy, dw, banner_h, 6.0, rcol.with_alpha(140), 1.0, false);
        p.draw_text(&format!("{}{}", tr("危险程度：", "Risk Level: "), rlbl), dx + 10.0, dy + 8.0, dw - 20.0, 18.0, 11.5, FontWeight::Bold, rcol, TextAlign::Left, true, false);
        p.draw_text(it.display_consequence(), dx + 10.0, dy + 28.0, dw - 20.0, banner_h - 34.0, 11.0, FontWeight::Normal, pal.text, TextAlign::Left, false, true);
        dy += banner_h + 14.0;

        p.draw_text(tr("项目作用", "Description"), dx, dy, dw, 18.0, 11.5, FontWeight::SemiBold, pal.accent_text, TextAlign::Left, true, false);
        dy += 20.0;
        p.draw_text(it.display_purpose(), dx, dy, dw, 62.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, false, true);
        dy += 68.0;

        p.draw_text(
            &format!(
                "{}{} ({} {}, {} {})",
                tr("扫描结果：", "Scan Result: "),
                cleaner::format_bytes(it.scanned_bytes),
                it.scanned_files,
                tr("个文件", "files"),
                it.targets.len(),
                tr("个位置", "locations")
            ),
            dx,
            dy,
            dw,
            20.0,
            11.5,
            FontWeight::SemiBold,
            pal.text,
            TextAlign::Left,
            true,
            false,
        );
        dy += 22.0;

        let is_chat = matches!(it.id, "app_wechat_media" | "app_wechat_cache" | "app_qq_media" | "app_qq_cache" | "app_im_office" | "app_intl_chat_media" | "app_intl_chat_cache");
        let bot_reserve = if is_chat { 50.0 } else { 14.0 };
        let list_bot = body_y + body_h - bot_reserve;

        if it.targets.is_empty() {
            st.detail_targets_max_scroll = 0.0;
            st.detail_targets_scroll = 0.0;
            p.draw_text(
                tr("该项目通过系统命令清理，无独立目录。", "Cleaned via system command; no standalone folder."),
                dx,
                dy + 4.0,
                dw,
                24.0,
                11.0,
                FontWeight::Normal,
                pal.text_sub,
                TextAlign::Left,
                false,
                true,
            );
        } else {
            p.draw_text(
                tr("垃圾所在目录（点击任意目录直接打开）：", "Target Locations (click any path to open):"),
                dx,
                dy,
                dw,
                18.0,
                10.5,
                FontWeight::Normal,
                pal.text_sub,
                TextAlign::Left,
                true,
                false,
            );
            dy += 24.0;

            let list_rc = RectF::new(dx, dy, dw, (list_bot - dy).max(40.0));
            st.detail_targets_area = list_rc;

            let card_h = 44.0f32;
            let card_gap = 8.0f32;
            let step = card_h + card_gap;
            let content_h = (it.targets.len() as f32) * step - card_gap;
            st.detail_targets_max_scroll = (content_h - list_rc.h).max(0.0);
            st.detail_targets_scroll = st.detail_targets_scroll.clamp(0.0, st.detail_targets_max_scroll);

            let has_sb = st.detail_targets_max_scroll > 1.0;
            let card_w = (list_rc.w - if has_sb { 10.0 } else { 0.0 }).max(120.0);

            p.push_clip(list_rc.x, list_rc.y, list_rc.w, list_rc.h);
            for (ti, t) in it.targets.iter().enumerate() {
                let cy = list_rc.y + (ti as f32) * step - st.detail_targets_scroll;
                if cy + card_h < list_rc.y || cy > list_rc.y + list_rc.h {
                    continue;
                }
                let crc = RectF::new(list_rc.x, cy, card_w, card_h);
                let cmd = format!("open_target_idx_{}", ti);
                let is_hov = st.hover_cmd == cmd;

                let bg = if is_hov {
                    pal.accent.with_alpha(28)
                } else {
                    pal.panel_bg
                };
                let border = if is_hov {
                    pal.accent.with_alpha(190)
                } else {
                    pal.panel_border.with_alpha(135)
                };
                p.fill_rounded_rect(crc.x, crc.y, crc.w, crc.h, 6.0, bg);
                p.stroke_rounded_rect(crc.x, crc.y, crc.w, crc.h, 6.0, border, 1.0, false);

                // Index badge
                let idx_txt = format!("{}.", ti + 1);
                p.draw_text(
                    &idx_txt,
                    crc.x + 8.0,
                    crc.y + 6.0,
                    20.0,
                    18.0,
                    10.5,
                    FontWeight::SemiBold,
                    if is_hov { pal.accent_text } else { pal.text_sub },
                    TextAlign::Left,
                    true,
                    false,
                );

                // Full wrapped path (up to 2 clean lines inside 44px card)
                let open_col_w = 54.0;
                let path_x = crc.x + 28.0;
                let path_w = (crc.w - 36.0 - open_col_w).max(60.0);
                p.draw_text(
                    &t.to_string_lossy(),
                    path_x,
                    crc.y + 6.0,
                    path_w,
                    card_h - 12.0,
                    10.5,
                    FontWeight::Normal,
                    if is_hov { pal.accent_text } else { pal.text },
                    TextAlign::Left,
                    false,
                    true,
                );

                // Right-side "打开 ↗" hint
                p.draw_text(
                    tr("打开 ↗", "Open ↗"),
                    crc.x + crc.w - open_col_w - 6.0,
                    crc.y,
                    open_col_w,
                    crc.h,
                    10.5,
                    if is_hov { FontWeight::SemiBold } else { FontWeight::Normal },
                    if is_hov { pal.accent_text } else { pal.text_sub },
                    TextAlign::Right,
                    true,
                    false,
                );

                let vis_top = crc.y.max(list_rc.y);
                let vis_bot = (crc.y + crc.h).min(list_rc.y + list_rc.h);
                if vis_bot > vis_top {
                    st.clicks.push((cmd, RectF::new(crc.x, vis_top, crc.w, vis_bot - vis_top)));
                }
            }
            p.pop_clip();

            if has_sb {
                let track_x = list_rc.x + list_rc.w - 5.0;
                let track_y = list_rc.y + 2.0;
                let track_h = (list_rc.h - 4.0).max(20.0);
                p.fill_rounded_rect(track_x, track_y, 4.0, track_h, 2.0, pal.panel_border.with_alpha(70));
                let thumb_h = ((list_rc.h / content_h.max(1.0)) * track_h).clamp(24.0, track_h);
                let ratio = (st.detail_targets_scroll / st.detail_targets_max_scroll).clamp(0.0, 1.0);
                let thumb_y = track_y + ratio * (track_h - thumb_h).max(0.0);
                p.fill_rounded_rect(track_x, thumb_y, 4.0, thumb_h, 2.0, pal.text_sub.with_alpha(150));
            }
        }

        if is_chat {
            draw_pill_btn(
                p,
                st,
                "goto_chat_migrate",
                tr("不想删除？去「聊天数据迁移」移到其他盘 →", "Don't delete? Move via Chat Migration →"),
                dx,
                body_y + body_h - 40.0,
                dw.min(280.0),
                28.0,
                true,
                Some(Rgba::rgb(0x25, 0x63, 0xEB)),
            );
        }
    }

    // Bottom Summary & Action Bar
    let bot_y = h - 58.0;
    p.fill_rect(0.0, bot_y, w, 58.0, pal.panel_sub);
    p.draw_line(0.0, bot_y, w, bot_y, pal.panel_border, 1.0);

    let checked_cnt = st.items.iter().filter(|i| i.checked).count();
    let checked_bytes: u64 = st.items.iter().filter(|i| i.checked).map(|i| i.scanned_bytes).sum();
    let total_scanned: u64 = st.items.iter().map(|i| i.scanned_bytes).sum();
    let has_high_checked = st.items.iter().any(|i| i.checked && i.risk == RiskLevel::High);

    p.draw_text(
        &format!(
            "{}{}  |  {} {} · {}{}{}",
            tr("已扫描总计：", "Scanned: "),
            cleaner::format_bytes(total_scanned),
            tr("已勾选", "Selected"),
            checked_cnt,
            tr("预计释放：", "Est. Free: "),
            cleaner::format_bytes(checked_bytes),
            if has_high_checked { tr("（含高危项，清理前将弹窗告知后果）", " (Includes high-risk items)") } else { "" }
        ),
        18.0,
        bot_y + 8.0,
        w - 318.0,
        20.0,
        12.5,
        FontWeight::SemiBold,
        if has_high_checked { Rgba::rgb(0xDC, 0x26, 0x26) } else { pal.text },
        TextAlign::Left,
        true,
        false,
    );
    p.draw_text(&st.status_text, 18.0, bot_y + 30.0, w - 318.0, 18.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);

    draw_pill_btn(p, st, "rescan", if st.busy_scanning { tr("扫描中…", "Scanning…") } else { tr("重新扫描", "Rescan") }, w - 296.0, bot_y + 12.0, 92.0, 34.0, false, None);
    let btn_lbl = if st.busy_cleaning {
        tr("正在清理…", "Cleaning…").to_string()
    } else if st.busy_scanning {
        format!("{} ({}/{})…", tr("扫描中", "Scanning"), st.scan_done_count, st.scan_total_count)
    } else {
        format!("{} ({})", tr("立即清理", "Clean Now"), cleaner::format_bytes(checked_bytes))
    };
    let clean_bg = if st.busy_scanning || st.busy_cleaning {
        Some(Rgba::rgb(0x64, 0x74, 0x8B))
    } else if has_high_checked {
        Some(Rgba::rgb(0xDC, 0x26, 0x26))
    } else {
        Some(Rgba::rgb(0x16, 0xA3, 0x4A))
    };
    draw_pill_btn(p, st, "clean_now", &btn_lbl, w - 196.0, bot_y + 12.0, 178.0, 34.0, true, clean_bg);
}

fn paint_tab_space(p: &Painter, st: &mut CleanerState, w: f32, h: f32) {
    let pal = st.pal;
    let tb_y = 62.0;

    let mut cx = 16.0;
    for drv_snap in st.drives.clone() {
        let letter = drv_snap.drive.chars().next().unwrap_or('C');
        let active = st.space_scope.eq_ignore_ascii_case(&drv_snap.drive);
        draw_pill_btn(p, st, &format!("wiz_drv_{}", letter), &drv_snap.drive, cx, tb_y, 48.0, 28.0, active, None);
        cx += 54.0;
    }
    draw_pill_btn(p, st, "wiz_drv_all", tr("全部磁盘", "All Drives"), cx, tb_y, 76.0, 28.0, st.space_scope == "ALL", None);

    draw_pill_btn(p, st, "wiz_mode_tree", tr("目录树下钻", "Folder Tree"), w - 306.0, tb_y, 92.0, 28.0, st.wiz_mode == SpaceSubMode::Tree, None);
    draw_pill_btn(p, st, "wiz_mode_files", tr("大文件前 50", "Top 50 Files"), w - 208.0, tb_y, 104.0, 28.0, st.wiz_mode == SpaceSubMode::BigFiles, None);
    draw_pill_btn(p, st, "wiz_refresh", if st.wiz_loading { tr("扫描中…", "Scanning…") } else { tr("重新扫描", "Rescan") }, w - 98.0, tb_y, 82.0, 28.0, false, None);

    let bc_y = 96.0;
    let mut bx = 16.0;
    if st.wiz.parent_root.is_some() {
        draw_pill_btn(p, st, "wiz_up", tr("⬆ 返回上一级", "⬆ Up"), bx, bc_y, 106.0, 24.0, false, None);
        bx += 114.0;
    }
    let bc_txt = if st.wiz_loading {
        st.space_prog_text.clone()
    } else {
        format!(
            "{}{}  |  {}{}  |  {} {} · {} {}",
            tr("当前位置：", "Path: "),
            do_core::i18n::t(&st.wiz.current_root),
            tr("真实占用：", "Real Size: "),
            cleaner::format_bytes(st.wiz.total_bytes),
            st.wiz.total_files,
            tr("个文件", "files"),
            st.wiz.total_dirs,
            tr("个目录", "folders")
        )
    };
    p.draw_text(&bc_txt, bx, bc_y + 2.0, w - bx - 16.0, 20.0, 11.5, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);

    let body_y = 126.0;
    let body_h = (h - body_y - 60.0).max(160.0);
    let left_w = ((w - 44.0) * 0.68).round();
    let right_x = 16.0 + left_w + 12.0;
    let right_w = (w - right_x - 16.0).max(220.0);

    p.fill_rounded_rect(16.0, body_y, left_w, body_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(16.0, body_y, left_w, body_h, 8.0, pal.panel_border, 1.0, false);

    p.draw_text(tr("名称 / 路径（支持原生右键操作）", "Name / Path (Right-click for Shell menu)"), 28.0, body_y + 6.0, left_w - 280.0, 20.0, 11.0, FontWeight::SemiBold, pal.text_sub, TextAlign::Left, true, false);
    p.draw_text(tr("占用比例", "Share"), 16.0 + left_w - 266.0, body_y + 6.0, 128.0, 20.0, 11.0, FontWeight::SemiBold, pal.text_sub, TextAlign::Left, true, false);
    p.draw_text(tr("占用大小", "Size"), 16.0 + left_w - 126.0, body_y + 6.0, 102.0, 20.0, 11.0, FontWeight::SemiBold, pal.text_sub, TextAlign::Right, true, false);
    p.draw_line(16.0, body_y + 28.0, 16.0 + left_w, body_y + 28.0, pal.panel_border, 1.0);

    let list_top = body_y + 30.0;
    let list_h = body_h - 32.0;
    let row_h = 34.0;
    let count = match st.wiz_mode {
        SpaceSubMode::Tree => st.wiz.entries.len(),
        SpaceSubMode::BigFiles => st.wiz.top_files.len(),
    };
    let max_scroll = ((count as f32) * row_h - list_h + 8.0).max(0.0);
    if st.wiz_scroll > max_scroll {
        st.wiz_scroll = max_scroll;
    }

    p.push_clip(17.0, list_top, left_w - 2.0, list_h);
    if count == 0 && !st.wiz_loading {
        p.draw_text("该目录下暂无文件，或可点击右上角「重新扫描」执行全量实扫。", 32.0, list_top + 24.0, left_w - 64.0, 24.0, 12.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    }
    let denom = st.wiz.total_bytes.max(1) as f32;
    for i in 0..count {
        let ry = list_top + 4.0 + (i as f32) * row_h - st.wiz_scroll;
        if ry + row_h < list_top || ry > list_top + list_h {
            continue;
        }
        let rc = RectF::new(22.0, ry, left_w - 26.0, row_h - 2.0);
        let cmd = format!("wiz_row_{}", i);
        let selected = st.wiz_selected_idx == Some(i);
        if selected {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.accent.with_alpha(38));
        } else if st.hover_cmd == cmd {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.panel_bg);
        }

        let (label, pct, bytes, sub_info) = match st.wiz_mode {
            SpaceSubMode::Tree => {
                let e = &st.wiz.entries[i];
                let icon = if e.is_dir { "📁 " } else { "📄 " };
                (format!("{}{}", icon, e.name), e.share_pct, e.bytes, if e.is_dir { format!("{} {}", e.file_count, tr("项", "items")) } else { String::new() })
            }
            SpaceSubMode::BigFiles => {
                let f = &st.wiz.top_files[i];
                let pct = (f.bytes as f32 / denom) * 100.0;
                (format!("📄 {}  ({})", f.name, f.path), pct, f.bytes, String::new())
            }
        };

        let name_w = (rc.w - 260.0).max(100.0);
        p.draw_text(&label, rc.x + 8.0, rc.y, name_w, rc.h, 11.5, FontWeight::Normal, pal.text, TextAlign::Left, true, false);

        let bar_x = rc.x + rc.w - 248.0;
        let bar_w = 124.0;
        let bar_y = rc.y + 8.0;
        let bar_h = 16.0;
        p.fill_rounded_rect(bar_x, bar_y, bar_w, bar_h, 3.0, pal.panel_border.with_alpha(90));
        let fill_w = (bar_w * (pct / 100.0).clamp(0.0, 1.0)).max(if pct > 0.0 { 2.0 } else { 0.0 });
        let bar_col = if pct >= 25.0 {
            Rgba::rgb(0xDC, 0x26, 0x26)
        } else if pct >= 10.0 {
            Rgba::rgb(0xEA, 0x58, 0x0C)
        } else {
            pal.accent
        };
        p.fill_rounded_rect(bar_x, bar_y, fill_w, bar_h, 3.0, bar_col.with_alpha(190));
        p.draw_text(&format!("{:.1}%", pct), bar_x + 4.0, bar_y, bar_w - 8.0, bar_h, 10.0, FontWeight::SemiBold, pal.text, TextAlign::Right, true, false);

        let sz_txt = if sub_info.is_empty() {
            cleaner::format_bytes(bytes)
        } else {
            format!("{} ({})", cleaner::format_bytes(bytes), sub_info)
        };
        p.draw_text(&sz_txt, rc.x + rc.w - 116.0, rc.y, 110.0, rc.h, 11.0, FontWeight::SemiBold, pal.text, TextAlign::Right, true, false);

        let vis_top = rc.y.max(list_top);
        let vis_bot = (rc.y + rc.h).min(list_top + list_h);
        if vis_bot > vis_top {
            st.clicks.push((cmd, RectF::new(rc.x, vis_top, rc.w, vis_bot - vis_top)));
        }
    }
    p.pop_clip();
    draw_scrollbar(p, st, 16.0 + left_w - 14.0, list_top + 4.0, list_h - 8.0, st.wiz_scroll, (count as f32) * row_h + 8.0, list_h);

    // Right Panel: File-Type Distribution
    p.fill_rounded_rect(right_x, body_y, right_w, body_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(right_x, body_y, right_w, body_h, 8.0, pal.panel_border, 1.0, false);
    p.draw_text(tr("文件类型空间分布", "Space by File Type"), right_x + 14.0, body_y + 12.0, right_w - 28.0, 22.0, 13.0, FontWeight::Bold, pal.text, TextAlign::Left, true, false);

    let type_palette = [
        Rgba::rgb(0xE1, 0x1D, 0x48),
        Rgba::rgb(0xEA, 0x58, 0x0C),
        Rgba::rgb(0xD9, 0x77, 0x06),
        Rgba::rgb(0x16, 0xA3, 0x4A),
        Rgba::rgb(0x25, 0x63, 0xEB),
        Rgba::rgb(0x7C, 0x3A, 0xED),
        Rgba::rgb(0x08, 0x91, 0xB2),
        Rgba::rgb(0x64, 0x74, 0x8B),
    ];
    let mut ty = body_y + 44.0;
    for (ti, ts) in st.wiz.type_stats.iter().enumerate() {
        if ty + 42.0 > body_y + body_h - 46.0 {
            break;
        }
        let col = type_palette[ti % type_palette.len()];
        p.draw_text(&format!("{} ({:.1}%)", do_core::i18n::t(&ts.label), ts.share_pct), right_x + 14.0, ty, right_w - 110.0, 18.0, 11.0, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
        p.draw_text(&cleaner::format_bytes(ts.bytes), right_x + right_w - 96.0, ty, 82.0, 18.0, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Right, true, false);
        let bw = right_w - 28.0;
        p.fill_rounded_rect(right_x + 14.0, ty + 20.0, bw, 8.0, 4.0, pal.panel_border.with_alpha(90));
        let fw = (bw * (ts.share_pct / 100.0).clamp(0.0, 1.0)).max(3.0);
        p.fill_rounded_rect(right_x + 14.0, ty + 20.0, fw, 8.0, 4.0, col);
        ty += 38.0;
    }

    p.draw_text(
        tr(
            "无排除全量实扫（含系统/隐藏/AppData/Program Files 等所有真实目录，仅防软链重复统计），关闭窗口自动卸载释放内存",
            "Unfiltered full disk scan (includes system, hidden, AppData, Program Files; symlink-safe). Memory freed on close.",
        ),
        right_x + 14.0,
        body_y + body_h - 42.0,
        right_w - 28.0,
        36.0,
        10.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        false,
        true,
    );

    let bot_y = h - 54.0;
    p.fill_rect(0.0, bot_y, w, 54.0, pal.panel_sub);
    p.draw_line(0.0, bot_y, w, bot_y, pal.panel_border, 1.0);
    let sel_txt = selected_wiz_path(st)
        .map(|p| format!("{}{}", tr("已选中（右键弹出原生菜单）：", "Selected (right-click for menu): "), p.display()))
        .unwrap_or_else(|| tr("右键任意文件或文件夹可弹出系统原生菜单（删除后自动刷新）· 双击文件夹逐层下钻", "Right-click any file/folder for Shell menu · Double-click folder to drill down").to_string());
    p.draw_text(&sel_txt, 18.0, bot_y + 16.0, w - 360.0, 22.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);

    if st.wiz_selected_idx.is_some() {
        draw_pill_btn(p, st, "wiz_open_sel", tr("打开所在位置", "Open Folder"), w - 332.0, bot_y + 12.0, 108.0, 30.0, false, None);
        if st.wiz_mode == SpaceSubMode::Tree {
            draw_pill_btn(p, st, "wiz_drill_sel", tr("进入目录", "Open"), w - 216.0, bot_y + 12.0, 88.0, 30.0, true, None);
        }
        draw_pill_btn(p, st, "wiz_recycle_sel", tr("移入回收站", "Recycle"), w - 120.0, bot_y + 12.0, 102.0, 30.0, true, Some(Rgba::rgb(0xDC, 0x26, 0x26)));
    }
}

fn paint_tab_chat_migrate(p: &Painter, st: &mut CleanerState, w: f32, h: f32) {
    let pal = st.pal;
    let tb_y = 62.0;

    p.draw_text(
        tr(
            "安全迁移微信、企业微信、QQ、飞书、钉钉等聊天图片/视频/文档目录到其他分区（系统无缝目录联接，无需重设软件）",
            "Safely migrate WeChat, WeCom, QQ, Feishu, DingTalk, Telegram, Discord, WhatsApp, Slack, Teams data via NTFS junction",
        ),
        16.0,
        tb_y + 4.0,
        w - 160.0,
        22.0,
        12.0,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    draw_pill_btn(
        p,
        st,
        "chat_rescan",
        if st.chat_scanning { tr("扫描中…", "Scanning…") } else { tr("重新扫描", "Rescan") },
        w - 116.0,
        tb_y,
        100.0,
        28.0,
        false,
        None,
    );

    let body_y = 98.0;
    let body_h = (h - body_y - 62.0).max(180.0);
    let left_w = ((w - 44.0) * 0.62).round();
    let right_x = 16.0 + left_w + 12.0;
    let right_w = (w - right_x - 16.0).max(260.0);

    p.fill_rounded_rect(16.0, body_y, left_w, body_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(16.0, body_y, left_w, body_h, 8.0, pal.panel_border, 1.0, false);

    let row_h = 74.0;
    let max_scroll = ((st.chat_items.len() as f32) * row_h - body_h + 12.0).max(0.0);
    if st.chat_scroll > max_scroll {
        st.chat_scroll = max_scroll;
    }

    p.push_clip(17.0, body_y + 1.0, left_w - 2.0, body_h - 2.0);
    if st.chat_items.is_empty() {
        let msg = if st.chat_scanning {
            tr("正在全盘定位聊天软件数据目录并计算空间占用，请稍候…", "Scanning chat application data folders across drives, please wait…")
        } else {
            tr("暂未检测到常见聊天软件数据目录（可点击右上角「重新扫描」）。", "No chat application data folders detected (click Rescan above).")
        };
        p.draw_text(msg, 30.0, body_y + 28.0, left_w - 60.0, 40.0, 12.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, false, true);
    }

    for (i, it) in st.chat_items.iter().enumerate() {
        let ry = body_y + 8.0 + (i as f32) * row_h - st.chat_scroll;
        if ry + row_h < body_y || ry > body_y + body_h {
            continue;
        }
        let rc = RectF::new(24.0, ry, left_w - 28.0, row_h - 6.0);
        let cmd = format!("chat_row_{}", i);
        let selected = st.chat_selected_idx == Some(i);
        if selected {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 7.0, pal.accent.with_alpha(34));
            p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 7.0, pal.accent, 1.2, false);
        } else if st.hover_cmd == cmd {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 7.0, pal.panel_bg);
        }

        // App title + running/migrated badge
        p.draw_text(&it.app_name, rc.x + 12.0, rc.y + 8.0, 180.0, 20.0, 13.0, FontWeight::Bold, pal.text, TextAlign::Left, true, false);

        let (bcol, blbl) = if it.already_migrated_to.is_some() {
            (Rgba::rgb(0x16, 0xA3, 0x4A), tr("已无缝迁移", "Migrated"))
        } else if it.is_running {
            (Rgba::rgb(0xDC, 0x26, 0x26), tr("运行中 · 需先退出", "Running · Quit first"))
        } else {
            (Rgba::rgb(0x25, 0x63, 0xEB), tr("就绪 · 可一键迁移", "Ready · Migrate"))
        };
        p.fill_rounded_rect(rc.x + 196.0, rc.y + 8.0, 122.0, 20.0, 4.0, bcol.with_alpha(36));
        p.draw_text(blbl, rc.x + 196.0, rc.y + 8.0, 122.0, 20.0, 10.0, FontWeight::SemiBold, bcol, TextAlign::Center, true, false);

        // Size on right
        p.draw_text(&cleaner::format_bytes(it.bytes), rc.x + rc.w - 126.0, rc.y + 8.0, 116.0, 20.0, 13.0, FontWeight::Bold, pal.text, TextAlign::Right, true, false);
        p.draw_text(&format!("{} {}", it.files, tr("个文件", "files")), rc.x + rc.w - 126.0, rc.y + 30.0, 116.0, 18.0, 10.0, FontWeight::Normal, pal.text_sub, TextAlign::Right, true, false);

        // Path line
        let path_line = if let Some(ref dst) = it.already_migrated_to {
            format!("{}  ➜  {}", it.source_path.display(), dst.display())
        } else {
            it.source_path.to_string_lossy().into_owned()
        };
        p.draw_text(&path_line, rc.x + 12.0, rc.y + 32.0, rc.w - 144.0, 18.0, 10.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
        p.draw_text(&it.folder_label, rc.x + 12.0, rc.y + 49.0, rc.w - 144.0, 16.0, 10.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);

        let vis_top = rc.y.max(body_y + 2.0);
        let vis_bot = (rc.y + rc.h).min(body_y + body_h - 2.0);
        if vis_bot > vis_top {
            st.clicks.push((cmd, RectF::new(rc.x, vis_top, rc.w, vis_bot - vis_top)));
        }
    }
    p.pop_clip();
    draw_scrollbar(p, st, 16.0 + left_w - 14.0, body_y + 6.0, body_h - 12.0, st.chat_scroll, (st.chat_items.len() as f32) * row_h + 12.0, body_h);

    // Right Migration Guide & Action Panel
    p.fill_rounded_rect(right_x, body_y, right_w, body_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(right_x, body_y, right_w, body_h, 8.0, pal.panel_border, 1.0, false);

    let dx = right_x + 16.0;
    let dw = right_w - 32.0;
    let mut dy = body_y + 16.0;
    p.draw_text(tr("一键安全迁移保障机制", "Safe 1-Click Migration Guarantees"), dx, dy, dw, 22.0, 13.5, FontWeight::Bold, pal.text, TextAlign::Left, true, false);
    dy += 28.0;

    let steps_txt = tr(
        "1. 进程锁定检查：迁移前自动检测对应聊天软件是否退出，杜绝数据库损坏。\n\n\
         2. 完整复制 + 数量校验：原盘数据全程只读不改，确认目标盘空间充裕且文件 100% 完整复制。\n\n\
         3. 无缝目录联接：将原目录无缝指向新分区，聊天软件无需更改任何路径设置，图片/视频/文档照常秒开；若任何一步失败立即自动回滚！",
        "1. Process Lock Check: Ensures the chat app is closed before migrating to prevent database corruption.\n\n\
         2. Full Copy + Verify: Original data stays read-only until target space and 100% file count/bytes are verified.\n\n\
         3. Seamless NTFS Junction: Links the original folder to the new drive so apps work without reconfiguration; auto-rolls back on any failure!",
    );
    p.draw_text(steps_txt, dx, dy, dw, 168.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, false, true);
    dy += 176.0;

    if let Some(it) = st.chat_selected_idx.and_then(|i| st.chat_items.get(i)).cloned() {
        p.fill_rounded_rect(dx, dy, dw, 86.0, 6.0, pal.accent.with_alpha(20));
        p.stroke_rounded_rect(dx, dy, dw, 86.0, 6.0, pal.accent.with_alpha(90), 1.0, false);
        p.draw_text(&format!("{}{}", tr("当前选中：", "Selected: "), it.app_name), dx + 10.0, dy + 8.0, dw - 20.0, 20.0, 12.0, FontWeight::Bold, pal.text, TextAlign::Left, true, false);
        p.draw_text(&format!("{}{} ({} {})", tr("数据大小：", "Size: "), cleaner::format_bytes(it.bytes), it.files, tr("个文件", "files")), dx + 10.0, dy + 32.0, dw - 20.0, 18.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
        p.draw_text(&format!("{}{}", tr("当前位置：", "Path: "), it.source_path.display()), dx + 10.0, dy + 54.0, dw - 20.0, 22.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);

        draw_pill_btn(
            p,
            st,
            "chat_migrate_now",
            if st.busy_migrating { tr("正在安全迁移中…", "Migrating safely…") } else { tr("选择目标分区并一键安全迁移…", "Choose Target Drive & Migrate…") },
            dx,
            body_y + body_h - 82.0,
            dw,
            34.0,
            true,
            if it.already_migrated_to.is_some() || st.busy_migrating {
                Some(Rgba::rgb(0x64, 0x74, 0x8B))
            } else {
                Some(Rgba::rgb(0x16, 0xA3, 0x4A))
            },
        );
        draw_pill_btn(p, st, "chat_open_dir", tr("在资源管理器打开此目录", "Open Folder in Explorer"), dx, body_y + body_h - 40.0, dw, 28.0, false, None);
    }

    let bot_y = h - 54.0;
    p.fill_rect(0.0, bot_y, w, 54.0, pal.panel_sub);
    p.draw_line(0.0, bot_y, w, bot_y, pal.panel_border, 1.0);
    p.draw_text(&st.status_text, 18.0, bot_y + 16.0, w - 36.0, 22.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
}

fn paint_tab_report(p: &Painter, st: &mut CleanerState, w: f32, h: f32) {
    let pal = st.pal;

    // Left Saved Report History Sidebar (238px wide)
    let side_x = 16.0;
    let side_y = 64.0;
    let side_w = 238.0;
    let side_h = (h - side_y - 62.0).max(200.0);
    st.history_area = RectF::new(side_x, side_y, side_w, side_h);

    p.fill_rounded_rect(side_x, side_y, side_w, side_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(side_x, side_y, side_w, side_h, 8.0, pal.panel_border, 1.0, false);

    p.draw_text(
        &format!("{} ({})", tr("历史报表", "Saved Reports"), st.saved_reports.len()),
        side_x + 12.0,
        side_y + 10.0,
        side_w - 24.0,
        20.0,
        12.0,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );

    let sel_cnt = st.saved_reports.iter().filter(|r| r.checked).count();
    draw_pill_btn(p, st, "rep_sel_all", tr("全选", "All"), side_x + 10.0, side_y + 36.0, 48.0, 24.0, false, None);
    draw_pill_btn(p, st, "rep_sel_none", tr("清空", "Clear"), side_x + 62.0, side_y + 36.0, 48.0, 24.0, false, None);
    draw_pill_btn(
        p,
        st,
        "rep_batch_del",
        &format!("{} ({})", tr("批量删除", "Delete"), sel_cnt),
        side_x + 116.0,
        side_y + 36.0,
        112.0,
        24.0,
        true,
        Some(if sel_cnt > 0 { Rgba::rgb(0xDC, 0x26, 0x26) } else { Rgba::rgb(0x64, 0x74, 0x8B) }),
    );
    p.draw_line(side_x, side_y + 68.0, side_x + side_w, side_y + 68.0, pal.panel_border, 1.0);

    let hlist_y = side_y + 72.0;
    let hlist_h = side_h - 76.0;
    let hrow_h = 54.0;
    let hmax = ((st.saved_reports.len() as f32) * hrow_h - hlist_h + 8.0).max(0.0);
    if st.history_scroll > hmax {
        st.history_scroll = hmax;
    }

    p.push_clip(side_x + 1.0, hlist_y, side_w - 2.0, hlist_h);
    if st.saved_reports.is_empty() {
        p.draw_text(tr("暂无已保存的历史报表", "No saved reports yet"), side_x + 14.0, hlist_y + 18.0, side_w - 28.0, 20.0, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    }
    for (i, r) in st.saved_reports.iter().enumerate() {
        let ry = hlist_y + 4.0 + (i as f32) * hrow_h - st.history_scroll;
        if ry + hrow_h < hlist_y || ry > hlist_y + hlist_h {
            continue;
        }
        let rc = RectF::new(side_x + 6.0, ry, side_w - 12.0, hrow_h - 4.0);
        let active = r.id == st.active_report_id;
        if active {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent.with_alpha(38));
            p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent, 1.0, false);
        } else if st.hover_cmd == format!("hist_row_{}", i) {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_bg);
        }

        let cb = RectF::new(rc.x + 8.0, rc.y + 15.0, 18.0, 18.0);
        if r.checked {
            p.fill_rounded_rect(cb.x, cb.y, cb.w, cb.h, 4.0, Rgba::rgb(0xDC, 0x26, 0x26));
            p.draw_text("✓", cb.x, cb.y, cb.w, cb.h, 11.5, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
        } else {
            p.stroke_rounded_rect(cb.x, cb.y, cb.w, cb.h, 4.0, pal.panel_border, 1.2, false);
        }

        let (tcol, tlbl) = if r.report_kind == ReportKind::ChatMigration {
            (Rgba::rgb(0x25, 0x63, 0xEB), tr("迁移", "Move"))
        } else {
            (Rgba::rgb(0x16, 0xA3, 0x4A), tr("清理", "Clean"))
        };
        p.fill_rounded_rect(rc.x + 30.0, rc.y + 6.0, 36.0, 16.0, 3.0, tcol.with_alpha(38));
        p.draw_text(tlbl, rc.x + 30.0, rc.y + 6.0, 36.0, 16.0, 9.0, FontWeight::Bold, tcol, TextAlign::Center, true, false);
        p.draw_text(&r.started_at, rc.x + 70.0, rc.y + 5.0, rc.w - 76.0, 18.0, 10.0, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
        p.draw_text(
            &cleaner::translate_report_status(&r.summary_label),
            rc.x + 30.0,
            rc.y + 26.0,
            rc.w - 36.0,
            18.0,
            10.5,
            FontWeight::Normal,
            tcol,
            TextAlign::Left,
            true,
            false,
        );

        let vis_top = rc.y.max(hlist_y);
        let vis_bot = (rc.y + rc.h).min(hlist_y + hlist_h);
        if vis_bot > vis_top {
            st.clicks.push((format!("hist_row_{}", i), RectF::new(rc.x, vis_top, rc.w, vis_bot - vis_top)));
            st.clicks.push((format!("hist_chk_{}", i), RectF::new(rc.x + 2.0, vis_top, 28.0, vis_bot - vis_top)));
        }
    }
    p.pop_clip();

    // Right Main Report Canvas
    let rx = side_x + side_w + 12.0;
    let rw = (w - rx - 16.0).max(400.0);

    let Some(rep) = st.last_report.clone() else {
        p.draw_text(
            tr(
                "尚未生成清理结果报表。\n请先在「垃圾清理」页签勾选项目并点击「立即清理」，清理结束后会自动生成并长期保存报表，支持图形化空间对比与 Excel / PDF 导出。",
                "No clean report generated yet.\nSelect items in Junk Clean and click Clean Now to generate a persistent report with Excel/PDF export.",
            ),
            rx + 24.0,
            150.0,
            rw - 48.0,
            80.0,
            13.0,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Center,
            false,
            true,
        );
        return;
    };

    // 4 KPI Summary Cards (y: 64..128)
    let is_mig = rep.report_kind == ReportKind::ChatMigration;
    let card_y = 64.0;
    let card_h = 64.0;
    let gap = 10.0;
    let card_w = ((rw - gap * 3.0) / 4.0).floor();
    let sec_unit = tr("秒", "s");
    let kpis = if let Some(ref mig) = rep.migration_detail {
        [
            (tr("迁移聊天软件", "Migrated App"), mig.app_name.clone(), pal.text),
            (tr("迁移数据总量", "Total Migrated"), cleaner::format_bytes(mig.migrated_bytes), Rgba::rgb(0x16, 0xA3, 0x4A)),
            (tr("迁移文件 / 校验", "Files / Verified"), format!("{} · 100%", mig.migrated_files), pal.accent_text),
            (tr("迁移耗时", "Duration"), format!("{:.2} {}", rep.duration_ms as f64 / 1000.0, sec_unit), pal.text),
        ]
    } else {
        [
            (tr("清理前勾选占用", "Selected Before"), cleaner::format_bytes(rep.total_before_bytes), pal.text),
            (tr("实际释放空间", "Actual Freed"), cleaner::format_bytes(rep.total_freed_bytes), Rgba::rgb(0x16, 0xA3, 0x4A)),
            (tr("已清理 / 跳过文件", "Cleaned / Skipped"), format!("{} / {}", rep.total_cleaned_files, rep.total_skipped_files), pal.accent_text),
            (tr("清理耗时", "Duration"), format!("{:.2} {}", rep.duration_ms as f64 / 1000.0, sec_unit), pal.text),
        ]
    };
    for (i, (title, val, col)) in kpis.iter().enumerate() {
        let cx = rx + (i as f32) * (card_w + gap);
        p.fill_rounded_rect(cx, card_y, card_w, card_h, 8.0, pal.panel_sub);
        p.stroke_rounded_rect(cx, card_y, card_w, card_h, 8.0, pal.panel_border, 1.0, false);
        p.draw_text(title, cx + 12.0, card_y + 8.0, card_w - 24.0, 16.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        p.draw_text(val, cx + 12.0, card_y + 28.0, card_w - 24.0, 26.0, 15.0, FontWeight::Bold, *col, TextAlign::Left, true, false);
    }

    // Optional Migration Path & Junction Summary Banner
    let mut cur_y = 136.0;
    if let Some(ref mig) = rep.migration_detail {
        let mh = 54.0;
        p.fill_rounded_rect(rx, cur_y, rw, mh, 8.0, Rgba::rgb(0x25, 0x63, 0xEB).with_alpha(20));
        p.stroke_rounded_rect(rx, cur_y, rw, mh, 8.0, Rgba::rgb(0x25, 0x63, 0xEB).with_alpha(100), 1.0, false);
        p.draw_text(
            &format!("{}{}   ➜   {}", tr("迁移路径：", "Migration Path: "), mig.source_path, mig.dest_path),
            rx + 12.0,
            cur_y + 7.0,
            rw - 24.0,
            18.0,
            11.5,
            FontWeight::SemiBold,
            pal.text,
            TextAlign::Left,
            true,
            false,
        );
        p.draw_text(
            &format!("{}{}  ·  {}", tr("联接方式：", "Junction: "), mig.junction_type, tr("状态：已通过完整性校验，聊天软件无需重设路径即可无缝使用", "Verified 100% complete; apps work without reconfiguration")),
            rx + 12.0,
            cur_y + 28.0,
            rw - 24.0,
            18.0,
            10.5,
            FontWeight::Normal,
            pal.text_body,
            TextAlign::Left,
            true,
            false,
        );
        cur_y += mh + 8.0;
    }

    // Graphical + Text Disk Free Space Comparison Chart (清理前/迁移前 → 清理后/迁移后)
    let drv_pairs: Vec<(&DriveSpaceSnapshot, &DriveSpaceSnapshot)> = rep
        .before_drives
        .iter()
        .filter_map(|bd| rep.after_drives.iter().find(|ad| ad.drive == bd.drive).map(|ad| (bd, ad)))
        .take(3)
        .collect();
    let drv_y = cur_y;
    let per_drv_h = 54.0;
    let drv_h = (32.0 + (drv_pairs.len().max(1) as f32) * per_drv_h).min(200.0);
    p.fill_rounded_rect(rx, drv_y, rw, drv_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(rx, drv_y, rw, drv_h, 8.0, pal.panel_border, 1.0, false);

    let (before_lbl, after_lbl, sec_hdr) = if is_mig {
        (tr("迁移前", "Before"), tr("迁移后", "After"), format!("{} ({} → {} · {})", tr("磁盘可用空间图形对比", "Drive Space Comparison"), tr("迁移前", "Before"), tr("迁移后", "After"), rep.finished_at))
    } else {
        (tr("清理前", "Before"), tr("清理后", "After"), format!("{} ({} → {} · {})", tr("磁盘可用空间图形对比", "Drive Space Comparison"), tr("清理前", "Before"), tr("清理后", "After"), rep.finished_at))
    };
    p.draw_text(
        &sec_hdr,
        rx + 12.0,
        drv_y + 7.0,
        rw - 240.0,
        18.0,
        11.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    // Chart Legend on top right
    let leg_x = rx + rw - 248.0;
    p.fill_rounded_rect(leg_x, drv_y + 10.0, 10.0, 10.0, 2.0, Rgba::rgb(0x64, 0x74, 0x8B));
    p.draw_text(tr("清理前已用", "Used Before"), leg_x + 14.0, drv_y + 7.0, 68.0, 16.0, 9.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    p.fill_rounded_rect(leg_x + 86.0, drv_y + 10.0, 10.0, 10.0, 2.0, Rgba::rgb(0x25, 0x63, 0xEB));
    p.draw_text(tr("清理后已用", "Used After"), leg_x + 100.0, drv_y + 7.0, 68.0, 16.0, 9.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    p.fill_rounded_rect(leg_x + 172.0, drv_y + 10.0, 10.0, 10.0, 2.0, Rgba::rgb(0x16, 0xA3, 0x4A));
    p.draw_text(tr("本次释放", "Freed"), leg_x + 186.0, drv_y + 7.0, 56.0, 16.0, 9.5, FontWeight::SemiBold, Rgba::rgb(0x16, 0xA3, 0x4A), TextAlign::Left, true, false);

    for (di, (bd, ad)) in drv_pairs.iter().enumerate() {
        let dy = drv_y + 30.0 + (di as f32) * per_drv_h;
        let tot = bd.total_bytes.max(1) as f32;
        let used_b = bd.total_bytes.saturating_sub(bd.free_bytes) as f32;
        let used_a = ad.total_bytes.saturating_sub(ad.free_bytes) as f32;
        let pct_b = (used_b / tot).clamp(0.0, 1.0);
        let pct_a = (used_a / tot).clamp(0.0, 1.0);
        let gain_pct = (pct_b - pct_a).max(0.0);
        let delta = ad.free_bytes as i128 - bd.free_bytes as i128;
        let sign = if delta >= 0 { "+" } else { "-" };

        p.draw_text(&bd.drive, rx + 12.0, dy + 4.0, 36.0, 20.0, 12.5, FontWeight::Bold, pal.text, TextAlign::Left, true, false);
        p.draw_text(&cleaner::format_bytes(bd.total_bytes), rx + 12.0, dy + 24.0, 64.0, 16.0, 9.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);

        let bar_x = rx + 80.0;
        let bar_w = (rw - 332.0).max(120.0);
        p.draw_text(before_lbl, bar_x, dy + 2.0, 40.0, 16.0, 9.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        p.fill_rounded_rect(bar_x + 42.0, dy + 4.0, bar_w - 42.0, 13.0, 4.0, pal.panel_border.with_alpha(90));
        let w_b = ((bar_w - 42.0) * pct_b).max(3.0);
        p.fill_rounded_rect(bar_x + 42.0, dy + 4.0, w_b, 13.0, 4.0, Rgba::rgb(0x64, 0x74, 0x8B));

        p.draw_text(after_lbl, bar_x, dy + 23.0, 40.0, 16.0, 9.5, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
        p.fill_rounded_rect(bar_x + 42.0, dy + 25.0, bar_w - 42.0, 13.0, 4.0, pal.panel_border.with_alpha(90));
        let w_a = ((bar_w - 42.0) * pct_a).max(3.0);
        p.fill_rounded_rect(bar_x + 42.0, dy + 25.0, w_a, 13.0, 4.0, Rgba::rgb(0x25, 0x63, 0xEB));
        if delta > 0 {
            let w_g = ((bar_w - 42.0) * gain_pct).max(4.0).min((bar_w - 42.0 - w_a).max(0.0));
            if w_g > 0.5 {
                p.fill_rounded_rect(bar_x + 42.0 + w_a, dy + 25.0, w_g, 13.0, 3.0, Rgba::rgb(0x16, 0xA3, 0x4A));
            }
        }

        // Right text comparison
        let tx = bar_x + bar_w + 10.0;
        let tw = (rx + rw - tx - 10.0).max(160.0);
        p.draw_text(
            &format!("{} {} ({:.1}% {})", tr("可用", "Free"), cleaner::format_bytes(bd.free_bytes), pct_b * 100.0, tr("已用", "used")),
            tx,
            dy + 2.0,
            tw,
            16.0,
            10.0,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Right,
            true,
            false,
        );
        p.draw_text(
            &format!(
                "{} {} ({}{}, {:.1}% {})",
                tr("可用", "Free"),
                cleaner::format_bytes(ad.free_bytes),
                sign,
                cleaner::format_bytes(delta.unsigned_abs() as u64),
                pct_a * 100.0,
                tr("已用", "used")
            ),
            tx,
            dy + 23.0,
            tw,
            16.0,
            10.5,
            FontWeight::SemiBold,
            if delta > 0 { Rgba::rgb(0x16, 0xA3, 0x4A) } else { pal.text },
            TextAlign::Right,
            true,
            false,
        );
    }

    // Scrollable Per-Item Cleanup Details Table
    let tbl_y = drv_y + drv_h + 10.0;
    let tbl_h = (h - tbl_y - 62.0).max(140.0);
    p.fill_rounded_rect(rx, tbl_y, rw, tbl_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(rx, tbl_y, rw, tbl_h, 8.0, pal.panel_border, 1.0, false);

    p.draw_text(tr("清理项目", "Item"), rx + 12.0, tbl_y + 7.0, 220.0, 20.0, 11.0, FontWeight::SemiBold, pal.text_sub, TextAlign::Left, true, false);
    p.draw_text(tr("清理前", "Before"), rx + rw - 386.0, tbl_y + 7.0, 80.0, 20.0, 11.0, FontWeight::SemiBold, pal.text_sub, TextAlign::Right, true, false);
    p.draw_text(tr("实际释放", "Freed"), rx + rw - 300.0, tbl_y + 7.0, 80.0, 20.0, 11.0, FontWeight::SemiBold, pal.text_sub, TextAlign::Right, true, false);
    p.draw_text(tr("清/跳", "C/S"), rx + rw - 214.0, tbl_y + 7.0, 68.0, 20.0, 11.0, FontWeight::SemiBold, pal.text_sub, TextAlign::Right, true, false);
    p.draw_text(tr("状态", "Status"), rx + rw - 140.0, tbl_y + 7.0, 118.0, 20.0, 11.0, FontWeight::SemiBold, pal.text_sub, TextAlign::Right, true, false);
    p.draw_line(rx, tbl_y + 28.0, rx + rw, tbl_y + 28.0, pal.panel_border, 1.0);

    let list_top = tbl_y + 30.0;
    let list_h = tbl_h - 34.0;
    let row_h = 28.0;
    let max_scroll = ((rep.items.len() as f32) * row_h - list_h + 8.0).max(0.0);
    if st.report_scroll > max_scroll {
        st.report_scroll = max_scroll;
    }

    p.push_clip(rx + 1.0, list_top, rw - 2.0, list_h);
    for (i, it) in rep.items.iter().enumerate() {
        let ry = list_top + 4.0 + (i as f32) * row_h - st.report_scroll;
        if ry + row_h < list_top || ry > list_top + list_h {
            continue;
        }
        let (rcol, rlbl) = risk_colors(it.risk);
        p.fill_rounded_rect(rx + 10.0, ry + 5.0, 50.0, 18.0, 4.0, rcol.with_alpha(36));
        p.draw_text(rlbl, rx + 10.0, ry + 5.0, 50.0, 18.0, 9.5, FontWeight::SemiBold, rcol, TextAlign::Center, true, false);

        p.draw_text(&cleaner::translate_report_item_name(&it.name), rx + 66.0, ry, (rw - 456.0).max(120.0), row_h, 11.0, FontWeight::Normal, pal.text, TextAlign::Left, true, false);
        p.draw_text(&cleaner::format_bytes(it.before_bytes), rx + rw - 386.0, ry, 80.0, row_h, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Right, true, false);
        p.draw_text(&cleaner::format_bytes(it.freed_bytes), rx + rw - 300.0, ry, 80.0, row_h, 11.0, FontWeight::Bold, Rgba::rgb(0x16, 0xA3, 0x4A), TextAlign::Right, true, false);
        p.draw_text(&format!("{}/{}", it.cleaned_files, it.skipped_files), rx + rw - 214.0, ry, 68.0, row_h, 10.5, FontWeight::Normal, pal.text_body, TextAlign::Right, true, false);
        p.draw_text(&cleaner::translate_report_status(&it.status), rx + rw - 140.0, ry, 118.0, row_h, 10.0, FontWeight::Normal, pal.text_sub, TextAlign::Right, true, false);
    }
    p.pop_clip();
    draw_scrollbar(p, st, rx + rw - 14.0, list_top + 4.0, list_h - 8.0, st.report_scroll, (rep.items.len() as f32) * row_h + 8.0, list_h);

    // Bottom Export Bar (Copy / Excel .xlsx / PDF .pdf)
    let bot_y = h - 54.0;
    p.fill_rect(0.0, bot_y, w, 54.0, pal.panel_sub);
    p.draw_line(0.0, bot_y, w, bot_y, pal.panel_border, 1.0);
    p.draw_text(&st.status_text, 18.0, bot_y + 16.0, w - 430.0, 22.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    draw_pill_btn(p, st, "report_copy", tr("复制文本", "Copy Text"), w - 394.0, bot_y + 12.0, 88.0, 30.0, false, None);
    draw_pill_btn(p, st, "report_export_xlsx", tr("导出表格 (.xlsx)", "Export (.xlsx)"), w - 298.0, bot_y + 12.0, 138.0, 30.0, true, Some(Rgba::rgb(0x16, 0xA3, 0x4A)));
    draw_pill_btn(p, st, "report_export_pdf", tr("导出 PDF 文档", "Export PDF"), w - 152.0, bot_y + 12.0, 134.0, 30.0, true, Some(Rgba::rgb(0x25, 0x63, 0xEB)));
}
