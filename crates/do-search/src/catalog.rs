use crate::pinyin::{self, CompiledTerm};
use do_core::native::{describe_window, force_foreground, shell_open, window_title};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchItemKind {
    App,
    Setting,
    Window,
}

#[derive(Debug, Clone)]
pub struct LaunchItem {
    pub kind: LaunchItemKind,
    pub name: String,
    pub sub_text: String,
    pub target: String,
    pub aliases: String,
    pub hwnd: isize,
    pub score: i32,
}

const BUILTIN_TOOLS: &[(&str, &str, &str, &str)] = &[
    ("记事本", "Windows 记事本", "notepad.exe", "notepad jishiben"),
    ("计算器", "Windows 计算器", "calc.exe", "calc jisuanqi"),
    ("画图", "Windows 画图", "mspaint.exe", "mspaint huatu"),
    ("命令提示符", "CMD 控制台", "cmd.exe", "cmd terminal"),
    ("PowerShell", "Windows PowerShell", "powershell.exe", "ps powershell"),
    ("任务管理器", "Task Manager", "taskmgr.exe", "taskmgr renwu"),
    ("控制面板", "Control Panel", "control.exe", "control kongzhimianban"),
    ("远程桌面连接", "Remote Desktop", "mstsc.exe", "mstsc rdp yuancheng"),
    ("注册表编辑器", "Registry Editor", "regedit.exe", "regedit zhucebiao"),
    ("服务", "Windows Services", "services.msc", "services fuwu"),
    ("设备管理器", "Device Manager", "devmgmt.msc", "devmgmt shebei"),
    ("磁盘管理", "Disk Management", "diskmgmt.msc", "diskmgmt cipan"),
    (
        "环境变量",
        "编辑系统环境变量",
        "rundll32.exe sysdm.cpl,EditEnvironmentVariables",
        "env huanjingbianliang",
    ),
];

const BUILTIN_SETTINGS: &[(&str, &str, &str)] = &[
    ("网络和 Internet", "ms-settings:network", "network wifi wangluo"),
    ("网络连接 (ncpa.cpl)", "ncpa.cpl", "ncpa adapter wangqia"),
    ("蓝牙和其他设备", "ms-settings:bluetooth", "bluetooth lanya"),
    ("显示设置", "ms-settings:display", "display screen xianshi fenbianlv"),
    ("声音设置", "ms-settings:sound", "sound audio shengyin yinliang"),
    ("通知和操作", "ms-settings:notifications", "notifications tongzhi"),
    ("电源和睡眠", "ms-settings:powersleep", "power battery dianyuan"),
    ("电源选项 (powercfg.cpl)", "powercfg.cpl", "powercfg dianyuan"),
    ("存储空间", "ms-settings:storagesense", "storage cunchu"),
    ("个性化 / 壁纸", "ms-settings:personalization", "personalization wallpaper bizhi"),
    ("颜色与深浅主题", "ms-settings:colors", "colors theme zhuti"),
    ("任务栏设置", "ms-settings:taskbar", "taskbar renwulan"),
    ("应用和功能", "ms-settings:appsfeatures", "apps uninstall yingyong"),
    ("程序和功能 (appwiz.cpl)", "appwiz.cpl", "appwiz xiezai"),
    ("默认应用", "ms-settings:defaultapps", "defaultapps moren"),
    ("启动应用", "ms-settings:startupapps", "startup kaiji"),
    ("账户信息", "ms-settings:yourinfo", "account zhanghu"),
    ("登录选项 (Windows Hello)", "ms-settings:signinoptions", "hello pin zhiwen"),
    ("时间和语言", "ms-settings:dateandtime", "time date shijian"),
    ("语言和区域 (OCR 语言包)", "ms-settings:regionlanguage", "language ocr yuyan"),
    ("区域设置 (intl.cpl)", "intl.cpl", "intl quyu"),
    ("隐私与安全性", "ms-settings:privacy", "privacy yinsi"),
    ("Windows 安全中心", "ms-settings:windowsdefender", "defender security anquan"),
    ("Windows 防火墙 (firewall.cpl)", "firewall.cpl", "firewall fanghuoqiang"),
    ("Windows 更新", "ms-settings:windowsupdate", "update gengxin"),
    ("系统信息 / 关于", "ms-settings:about", "about system guanyu"),
    ("系统属性 (sysdm.cpl)", "sysdm.cpl", "sysdm xitongshuxing"),
    ("剪贴板设置", "ms-settings:clipboard", "clipboard jiantieban"),
    ("多任务处理", "ms-settings:multitasking", "multitask duorenwu"),
    ("鼠标设置", "ms-settings:mousetouchpad", "mouse shubiao"),
    ("键盘与输入法", "ms-settings:typing", "keyboard shurufa"),
    ("打印机和扫描仪", "ms-settings:printers", "printer dayinji"),
    ("代理服务器", "ms-settings:network-proxy", "proxy daili"),
    ("VPN 设置", "ms-settings:network-vpn", "vpn"),
    ("远程桌面设置", "ms-settings:remotedesktop", "rdp yuancheng"),
    ("开发者选项", "ms-settings:developers", "developer kaifazhe"),
    ("字体设置", "ms-settings:fonts", "fonts ziti"),
    ("辅助功能", "ms-settings:easeofaccess", "accessibility fuzhu"),
];

const BUILTIN_ALIASES: &[(&str, &str)] = &[
    ("vsc", "visual studio code"),
    ("vscode", "visual studio code"),
    ("wx", "微信"),
    ("wechat", "微信"),
    ("qq", "qq"),
    ("edge", "microsoft edge"),
    ("chrome", "google chrome"),
    ("calc", "计算器"),
    ("notepad", "记事本"),
    ("cmd", "命令提示符"),
    ("ps", "powershell"),
    ("wt", "windows terminal"),
    ("mstsc", "远程桌面连接"),
    ("regedit", "注册表编辑器"),
];

pub struct AppAndSettingsCatalog {
    items: Vec<LaunchItem>,
}

impl Default for AppAndSettingsCatalog {
    fn default() -> Self {
        Self::build(&[], &[])
    }
}

impl AppAndSettingsCatalog {
    pub fn build(portable_dirs: &[String], custom_aliases: &[String]) -> Self {
        let mut alias_map: HashMap<String, Vec<String>> = HashMap::new();
        for &(a, t) in BUILTIN_ALIASES {
            alias_map
                .entry(t.to_lowercase())
                .or_default()
                .push(a.to_string());
        }
        for line in custom_aliases {
            if let Some((a, t)) = line.split_once('=') {
                let a = a.trim();
                let t = t.trim().to_lowercase();
                if !a.is_empty() && !t.is_empty() {
                    alias_map.entry(t).or_default().push(a.to_string());
                }
            }
        }

        let mut items = Vec::new();

        // 1. Built-in system tools
        for &(name, sub, target, aliases) in BUILTIN_TOOLS {
            items.push(LaunchItem {
                kind: LaunchItemKind::App,
                name: name.to_string(),
                sub_text: sub.to_string(),
                target: target.to_string(),
                aliases: merge_aliases(aliases, name, target, &alias_map),
                hwnd: 0,
                score: 0,
            });
        }

        // 2. Start Menu .lnk
        let mut start_dirs = Vec::new();
        if let Ok(pd) = std::env::var("ProgramData") {
            start_dirs.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        if let Ok(ad) = std::env::var("APPDATA") {
            start_dirs.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        let mut seen_names = std::collections::HashSet::new();
        for dir in start_dirs {
            scan_start_menu(&dir, 0, &mut items, &mut seen_names, &alias_map);
        }

        // 3. Portable dirs .exe (depth <= 3)
        for pdir in portable_dirs {
            let cleaned = expand_env_vars_simple(pdir.trim().trim_matches('"'));
            let p = Path::new(cleaned.trim_end_matches(['\\', '/']));
            if p.is_dir() {
                scan_portable_exes(p, 0, &mut items, &mut seen_names, &alias_map);
            }
        }

        // 4. 38 Windows Settings
        for &(name, target, aliases) in BUILTIN_SETTINGS {
            items.push(LaunchItem {
                kind: LaunchItemKind::Setting,
                name: name.to_string(),
                sub_text: target.to_string(),
                target: target.to_string(),
                aliases: aliases.to_string(),
                hwnd: 0,
                score: 0,
            });
        }

        Self { items }
    }

    pub fn search(&self, terms: &[CompiledTerm], enable_pinyin: bool, limit: usize) -> Vec<LaunchItem> {
        let mut scored: Vec<LaunchItem> = Vec::new();
        for it in &self.items {
            if terms.is_empty() {
                let mut c = it.clone();
                c.score = if it.kind == LaunchItemKind::App { 58 } else { 50 };
                scored.push(c);
                continue;
            }
            let s = score_launch_item(it, terms, enable_pinyin);
            if s > 0 {
                let mut c = it.clone();
                c.score = s;
                scored.push(c);
            }
        }
        scored.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
        scored.truncate(limit);
        scored
    }
}

fn score_launch_item(it: &LaunchItem, terms: &[CompiledTerm], enable_pinyin: bool) -> i32 {
    let name_chars: Vec<char> = it.name.chars().collect();
    let name_lower: Vec<char> = it.name.to_lowercase().chars().collect();
    let has_han = pinyin::PinyinDict::contains_han(&it.name);
    let aux = format!("{} {} {}", it.aliases, it.sub_text, it.target);
    let aux_chars: Vec<char> = aux.chars().collect();
    let aux_lower: Vec<char> = aux.to_lowercase().chars().collect();
    let aux_han = pinyin::PinyinDict::contains_han(&aux);

    let mut total = 0i32;
    for t in terms {
        let s_name = pinyin::score_single_term(
            &it.name,
            &name_chars,
            &name_lower,
            has_han,
            t,
            terms.len() == 1,
            enable_pinyin,
        );
        if s_name > 0 {
            total += s_name;
        } else {
            let s_aux = pinyin::score_single_term(
                &aux,
                &aux_chars,
                &aux_lower,
                aux_han,
                t,
                terms.len() == 1,
                enable_pinyin,
            );
            if s_aux > 0 {
                total += (s_aux / 3).max(25);
            } else {
                return 0;
            }
        }
    }
    if it.kind == LaunchItemKind::App {
        total += 8;
    }
    total
}

fn merge_aliases(
    base: &str,
    name: &str,
    target: &str,
    map: &HashMap<String, Vec<String>>,
) -> String {
    let mut parts = Vec::new();
    if !base.is_empty() {
        parts.push(base.to_string());
    }
    let nl = name.to_lowercase();
    let tl = target.to_lowercase();
    for (k, vs) in map {
        if nl.contains(k) || tl.contains(k) {
            parts.extend(vs.iter().cloned());
        }
    }
    parts.join(" ")
}

fn scan_start_menu(
    dir: &Path,
    depth: usize,
    out: &mut Vec<LaunchItem>,
    seen: &mut std::collections::HashSet<String>,
    alias_map: &HashMap<String, Vec<String>>,
) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            scan_start_menu(&p, depth + 1, out, seen, alias_map);
            continue;
        }
        if p.extension()
            .and_then(|e| e.to_str())
            .map(|s| !s.eq_ignore_ascii_case("lnk"))
            .unwrap_or(true)
        {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = stem.to_lowercase();
        if lower.contains("uninstall") || stem.contains("卸载") {
            continue;
        }
        if !seen.insert(lower) {
            continue;
        }
        let target = p.to_string_lossy().into_owned();
        out.push(LaunchItem {
            kind: LaunchItemKind::App,
            name: stem.to_string(),
            sub_text: "开始菜单应用".to_string(),
            aliases: merge_aliases("", stem, &target, alias_map),
            target,
            hwnd: 0,
            score: 0,
        });
    }
}

fn expand_env_vars_simple(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let key = &after[..end];
            if !key.is_empty() {
                if let Ok(val) = std::env::var(key) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(key);
                    out.push('%');
                }
                rest = &after[end + 1..];
                continue;
            }
        }
        out.push('%');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn scan_portable_exes(
    dir: &Path,
    depth: usize,
    out: &mut Vec<LaunchItem>,
    seen: &mut std::collections::HashSet<String>,
    alias_map: &HashMap<String, Vec<String>>,
) {
    if depth > 3 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            scan_portable_exes(&p, depth + 1, out, seen, alias_map);
            continue;
        }
        if p.extension()
            .and_then(|e| e.to_str())
            .map(|s| !s.eq_ignore_ascii_case("exe"))
            .unwrap_or(true)
        {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = stem.to_lowercase();
        if lower.starts_with("unins") || lower.contains("crash") || lower.contains("helper") {
            continue;
        }
        if !seen.insert(lower) {
            continue;
        }
        let target = p.to_string_lossy().into_owned();
        out.push(LaunchItem {
            kind: LaunchItemKind::App,
            name: stem.to_string(),
            sub_text: dir.to_string_lossy().into_owned(),
            aliases: merge_aliases("", stem, &target, alias_map),
            target,
            hwnd: 0,
            score: 0,
        });
    }
}

pub fn enum_open_windows(terms: &[CompiledTerm], enable_pinyin: bool) -> Vec<LaunchItem> {
    let mut raw: Vec<LaunchItem> = Vec::new();
    let self_pid = unsafe { GetCurrentProcessId() };
    let mut ctx = (&mut raw, self_pid);

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let (list, self_pid) = &mut *(lparam.0 as *mut (&mut Vec<LaunchItem>, u32));
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == *self_pid {
            return BOOL(1);
        }
        let title = window_title(hwnd);
        if title.trim().is_empty() || title == "Program Manager" {
            return BOOL(1);
        }
        list.push(LaunchItem {
            kind: LaunchItemKind::Window,
            name: title,
            sub_text: format!("窗口 · {}", describe_window(hwnd)),
            target: String::new(),
            aliases: String::new(),
            hwnd: hwnd.0 as isize,
            score: 50,
        });
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize));
    }

    if terms.is_empty() {
        return raw;
    }

    let mut out = Vec::new();
    for mut it in raw {
        let s = score_launch_item(&it, terms, enable_pinyin);
        if s > 0 {
            it.score = s;
            out.push(it);
        }
    }
    out.sort_by(|a, b| b.score.cmp(&a.score));
    out
}

pub fn launch_item(item: &LaunchItem) -> bool {
    match item.kind {
        LaunchItemKind::Window => {
            if item.hwnd != 0 {
                force_foreground(HWND(item.hwnd as *mut _))
            } else {
                false
            }
        }
        LaunchItemKind::App | LaunchItemKind::Setting => {
            if let Some((exe, args)) = item.target.split_once(' ') {
                if exe.to_ascii_lowercase().ends_with(".exe") {
                    return shell_open(exe, "open", args);
                }
            }
            shell_open(&item.target, "open", "")
        }
    }
}
