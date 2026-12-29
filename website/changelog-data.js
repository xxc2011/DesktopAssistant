// Shared release changelog data for Desktop Assistant (used by index.html & changelog.html)
window.DA_CHANGELOG_HOME_LIMIT = 10;

window.DA_CHANGELOG = [
  {
    version: "v2.4.30",
    date: "2026-12-29",
    latest: true,
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.30.exe",
    titleZh: "新增网络唤醒（支持 Tailscale 中继 / SSH / Webhook）· 设置窗口左侧 5 分组导航与单实例 · 清理扫描动态化降误报",
    titleEn: "Wake-on-LAN & Tailscale/SSH/Webhook Relay · 5-Group Settings Sidebar & Single-Instance · Dynamic Cleaner Hygiene",
    itemsZh: [
      "新增完整网络唤醒（Wake-on-LAN）模块：支持多网卡并发魔术包（含 SecureOn）、局域网 ARP 扫描导入、设备在线探测、定时开机（每日/法定工作日/周末/单次）与托盘快捷唤醒；内置带令牌认证的 Tailscale/局域网 HTTP 唤醒中继服务，同时支持 SSH 与 Webhook 远程唤醒，并附详细分步配置与测试指引。",
      "设置窗口左侧导航重构：将 18 个设置页归纳为「基础与外观 / 桌面组件 / 效率工具 / 定时与网络 / 系统」5 大分组左侧边栏（支持独立滚轮滚动与手型悬停反馈），告别顶部拥挤标签栏。",
      "设置窗口严格单实例保护：重复点击设置入口时自动唤醒并前置已有设置窗口，同时精准切换到目标页签，避免出现多个设置窗口。",
      "安全与代码结构优化：电脑清理大师改为基于目录结构动态探测浏览器缓存（移除硬编码浏览器名称列表与敏感词文案）；新安装默认关闭开机自启与动态壁纸（老用户既有配置保持不变），减少杀软静态启发式误报。"
    ],
    itemsEn: [
      "Full Wake-on-LAN (WoL) Suite: supports multi-NIC concurrent Magic Packets (with SecureOn), LAN ARP device scanning, online reachability probing, scheduled wake-ups (daily/workdays/weekends/once), and tray quick-wake menu; includes a built-in token-authenticated Tailscale/LAN HTTP relay server, SSH/Webhook remote wake, and an in-app step-by-step setup guide.",
      "5-Group Left-Sidebar Settings Redesign: reorganized all 18 settings pages into 5 clear groups (General & Appearance, Desktop Widgets, Productivity, Scheduling & Network, System) with independent wheel scrolling and hand hover cursors.",
      "Strict Settings Single-Instance Guard: reopening Settings automatically restores and focuses the existing window and switches directly to the requested tab instead of opening duplicates.",
      "Security & Code Hygiene: refactored PC Cleaner to dynamically discover Chromium/Gecko cache directories without hardcoded browser lists or sensitive wording, and defaulted fresh installs to auto-start and live wallpaper off (preserving existing users' settings) to reduce AV heuristic false positives."
    ]
  },
  {
    version: "v2.4.29",
    date: "2026-12-29",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.29.exe",
    titleZh: "天气默认自动定位与一站式城市搜索弹窗 · 电脑清理大师目录逐项打开与舒展排版 · 更新下载链路提速优化",
    titleEn: "Weather Auto-Location & Guided City Picker · Clickable PC Cleaner Paths · IPv4 & CDN Cache Optimizations",
    itemsZh: [
      "天气默认自动定位：未手动设定城市时启动自动通过多源 IP 定位（国内优先精准气象编码，海外自动经纬度回退；保留老用户已手动指定的城市），并修复 7 天预报兜底逻辑与设置保存即刻刷新。",
      "城市搜索界面与指引重构：设置页升级为「定位状态卡片 + 搜索并切换城市 / 自动定位」按钮；新增同风格一站式城市搜索选择弹窗（两步指引、回车异步搜索、常用城市快捷列表、单击选中/双击直达）。",
      "电脑清理大师垃圾目录交互升级：移除底部「在资源管理器打开首个目录」按钮，完整展示全部垃圾目录并改为舒展可点击卡片（支持逐项直接打开或自动定位上级目录、滚轮滚动与手型光标）。",
      "在线更新与下载链路优化：全局网络优先 IPv4（兼容 IPv6 回退），移除 .exe 下载缓存击穿参数并配合 R2 Cache-Control 提升 CDN 缓存命中率。"
    ],
    itemsEn: [
      "Weather Auto-Location: automatically detects your city via multi-source IP geolocation when unconfigured (preferring native CMA codes in China and geo coordinates globally; preserves existing manual cities), fixes 7-day forecast fallback, and refreshes immediately on Save.",
      "Guided City Picker UI: redesigned the Date & Weather panel with a clear location status card and prominent Search & Switch City / Auto-Locate buttons, backed by a matching D2D picker dialog with step-by-step hints, async Enter search, popular cities, and double-click apply.",
      "PC Cleaner Clickable Locations: removed the single 'Open Folder in Explorer' footer button, displays all target paths without truncation as roomy clickable cards (with direct open / parent fallback, independent wheel scroll, and hand cursor).",
      "Updater & CDN Optimization: prefers IPv4 with graceful IPv6 fallback globally, removes per-second cache busters and no-cache headers on .exe downloads, and sets Cache-Control on R2 uploads for better edge cache hit rates."
    ]
  },
  {
    version: "v2.4.28",
    date: "2026-12-28",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.28.exe",
    titleZh: "桌面格子 Shell 集成全面加固：IFileOperation 重命名提权/撤销 · CMINVOKECOMMANDINFOEX · 跨目录多选菜单 · 剪切半透明反馈",
    titleEn: "Full Box Shell Integration Hardening: IFileOperation Rename, CMINVOKECOMMANDINFOEX, Batch Menu & Cut Dimming",
    itemsZh: [
      "重命名底层升级为 COM IFileOperation::RenameItem：支持公共桌面等受保护目录自动弹出 UAC 提权确认、接入 Windows Ctrl+Z 撤销栈与 SHChangeNotify(SHCNE_RENAMEITEM) 广播，并在修改普通文件扩展名时弹窗提醒防止误改。",
      "右键菜单稳定性加固：升级为 CMINVOKECOMMANDINFOEX（携带点击坐标 ptInvoke、Unicode 与异步标志），并采用 UI 线程安全队列延迟 15 秒回收菜单宿主句柄，避免属性页/压缩工具/云盘等异步 Shell 弹窗闪退或失去焦点。",
      "新增跨目录多选批量右键菜单：在自定义格子中混选不同目录/盘符文件时，自动弹出批量操作菜单（显示项数、全部打开、复制全部路径、从此格子移出、删除到回收站），不再静默只处理第一个文件。",
      "新增剪切文件半透明视觉反馈：基于 GetClipboardSequenceNumber() 零开销缓存，在平铺 / 图片预览（含真缩略图）/ 详细信息三种视图中实时淡化被剪切文件的图标与文字，并响应 WM_CLIPBOARDUPDATE 即时重绘。"
    ],
    itemsEn: [
      "COM IFileOperation::RenameItem: supports automatic UAC elevation for protected locations like Public Desktop, Windows Explorer Ctrl+Z undo stack, SHChangeNotify broadcasts, and extension-change confirmation prompts.",
      "Context Menu Hardening: upgraded to CMINVOKECOMMANDINFOEX (passing ptInvoke, Unicode, and async flags) with deferred 15s UI-thread host cleanup so async Shell dialogs (Properties, archivers, cloud extensions) stay stable.",
      "Cross-Folder Multi-Select Batch Menu: selecting items across multiple folders in custom boxes now displays a complete batch context menu (Open All, Copy All Paths, Remove from Box, Delete to Recycle Bin) instead of silently targeting only the first item.",
      "Real-Time Cut Dimming: caches DROPEFFECT_MOVE paths via GetClipboardSequenceNumber() and dims cut icons, thumbnails, and labels across Tiles, Image Preview, and Details views immediately on WM_CLIPBOARDUPDATE."
    ]
  },
  {
    version: "v2.4.27",
    date: "2026-12-28",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.27.exe",
    titleZh: "修复所有格子右键重命名不显示/无效 · 在线更新弹窗支持汇总展示最近 3 个新版本更新内容",
    titleEn: "Fix Box Item Rename Context Menu · Multi-Version Changelog (Up to 3 Releases) in Updater",
    itemsZh: [
      "修复所有格子内文件夹、文件、图片无法重命名 / 右键不显示「重命名」的问题：在独立自绘格子菜单中自动检测并补齐「重命名(&M)」，统一拦截并弹出与应用风格一致的重命名对话框；文件默认仅选中主干保留扩展名、文件夹全选、支持仅修改大小写与非法字符/重名校验，并同步更新自定义格子 pins 引用。",
      "在线更新弹窗新增跨版本更新日志汇总：当用户当前版本落后于最新版本多个版本时，自动从 changelog-data.js 拉取并按从新到旧分节展示最近最多 3 个新版本的标题与更新条目；拉取失败时自动回退显示 version.js 当前版本说明。"
    ],
    itemsEn: [
      "Fixed missing/non-working Rename for folders, files, and images across all boxes and views: detects and inserts a visible 'Rename(&M)' entry in the native context menu, intercepts it to show an in-app rename dialog (stem-only selection for files, case-only rename, invalid-name/collision checks, and automatic pin-box reference updates).",
      "Multi-version updater changelog: when updating across multiple versions, automatically fetches changelog-data.js and displays up to the 3 most recent releases grouped newest-first inside the scrollable update dialog (falls back cleanly to version.js when unavailable)."
    ]
  },
  {
    version: "v2.4.26",
    date: "2026-12-28",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.26.exe",
    titleZh: "前台窗口任务栏图标 & 托盘防丢定位 · 修复便携目录搜索并新增搜索历史 · 静态资源迁入 PE .rsrc",
    titleEn: "Taskbar Icons & Tray Recovery · Portable Search Fix & History · PE .rsrc Resource Migration",
    itemsZh: [
      "独立前台窗口任务栏图标与托盘增强：设置、文件搜索、电脑清理大师、检查更新与录屏导出等主要前台窗口切换为标准任务栏窗口并绑定 app.ico 图标；监听 TaskbarCreated 广播在资源管理器重启后自动重建托盘图标；托盘菜单新增「打开程序所在目录」一键打开并选中 DesktopAssistant.exe。",
      "修复便携软件目录搜不到（含搜索自身）的问题：scan_all() 正式纳入 portable_app_dirs 与 index_dirs 显式扫描并支持环境变量与引号清理；修复父目录排除规则误拦截显式指定目录及子目录的问题；保存设置后自动重建搜索索引与「应用与设置」目录。",
      "新增持久化文件搜索历史：自动记录最近 20 条搜索词至 search_history.json；输入框为空时列表顶部自动显示「最近搜索」胶囊条，支持点击立即重搜、右键删除单条或一键清空全部历史。",
      "静态资源迁入标准 Windows PE .rsrc (RT_RCDATA)：移除全部 15 处 include_bytes! / include_str!，改由 Win32 FindResourceW 零拷贝加载，大幅降低 .rdata 体积与香农熵，同时维持约 10.7 MB 体积优化便携单文件。",
      "细节修复：优化壁纸 TranscodedWallpaper 回退与 Direct2D 文本灰度抗锯齿渲染。"
    ],
    itemsEn: [
      "Taskbar Icons & Tray Enhancements: Settings, Search, PC Cleaner, Updater, and Recording Export now appear on the taskbar with app.ico; listens for TaskbarCreated to auto-restore lost tray icons; added 'Open Program Folder' to the tray menu.",
      "Fixed Portable Directory Search: scan_all() now scans portable_app_dirs and index_dirs with env-var expansion and quote stripping; explicit user directories now override parent-directory exclusion rules; saving Settings automatically refreshes the search index and app catalog.",
      "Persistent Search History: records up to 20 recent queries in search_history.json and displays a compact 'Recent' chip bar when the input box is empty (click to re-search, right-click to remove single entry, or Clear All).",
      "Windows PE .rsrc (RT_RCDATA) Migration: replaced all 15 include_bytes! / include_str! macros with zero-copy Win32 resource loading, significantly reducing .rdata size and entropy while keeping the compact ~10.7 MB single-file build.",
      "Polish: improved TranscodedWallpaper fallback and Direct2D grayscale text rendering."
    ]
  },
  {
    version: "v2.4.25",
    date: "2026-12-25",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.25.exe",
    titleZh: "重磅新增「贴图」悬浮窗与原生硬件加速「录屏」剪辑导出套件",
    titleEn: "New PixPin-Style Floating Pin Windows & Native Hardware-Accelerated Screen Recorder",
    itemsZh: [
      "新增 PixPin 风格「📌 贴图」悬浮窗：截图工具栏「识字」前一键贴图最顶层显示；支持滚轮 10%/Alt 1% 缩放、中键还原 1:1、交互式文本选择 (E)、文档/表格/公式/二维码识别、旋转翻转/灰度反色/亮度调节/不透明度等图像处理、空格标注、鼠标穿透透明控制胶囊、多图拼接 (Alt+D)、贴图分组管理与缩略图漫游 (R)。",
      "新增原生「🎥 录屏」功能（Ctrl+Alt+G 或截图栏按 G）：无需任何外部 ffmpeg 依赖，内置 Media Foundation 硬件 H.264/AAC MP4 与高效率 GIF 编码，支持 WASAPI 系统声音回环 + 麦克风采集、静止帧零成本去重及普通预览 / 快速直存双模式。",
      "与「设置」风格完全一致的回放剪辑导出窗：支持时间轴拖拽裁剪起点/终点、0.5x~2.0x 倍速、系统音/麦克风混音音量调节、单帧直接贴图与后台异步带进度条导出；「设置 → 截图」同步补齐贴图与录屏热键、默认目录及音频选项。",
      "全新两段式在线自动更新体验：支持启动静默检测与设定天数到期自动复检；检测到新版本时先在屏幕右下角弹出精巧提醒卡片，点击「立即更新」后展开更新详情、杀软误报说明、可点击的 GitHub 开源源码直达链接，并在底部呈现平滑实时下载进度条完成一键替换重启。"
    ],
    itemsEn: [
      "PixPin-Style Floating Pin Windows ('📌 Pin' before OCR): always-on-top floating cards with 10%/1% zoom, interactive OCR text selection (E), Document/Table/Formula/QR recognition, rotate/flip/grayscale/invert/brightness/opacity image processing, inline annotations (Space), click-through mode with floating pill, collage stitch (Alt+D), pin groups, and thumbnail pan mode (R).",
      "Zero-Dependency Native Screen Recorder (Ctrl+Alt+G or 'G' in screenshot toolbar): hardware-accelerated Media Foundation MP4 (H.264/AAC) & fast GIF export, WASAPI system loopback + microphone capture, zero-cost static-frame deduplication, and Normal Preview vs Quick Direct-Save modes.",
      "Settings-Matched Trim & Export Studio: timeline scrubbing, trim start/end, 0.5x-2.0x speed, system/mic audio mixing sliders, Pin Current Frame, and non-blocking async background export with live progress bar; Settings -> Screenshot updated with Pin & Recording hotkeys and options.",
      "New Two-Stage Online Updater UX: runs automatic check on startup plus scheduled interval polling, displays a sleek bottom-right notification toast leading into a rich changelog modal with antivirus false-positive notice, clickable GitHub source link, and a live download progress bar."
    ]
  },
  {
    version: "v2.4.24",
    date: "2026-12-25",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.24.exe",
    titleZh: "强化跨程序剪切粘贴兼容：保留原生 Shell 活体剪贴板对象与无锁 OleGetClipboard 校验",
    titleEn: "Enhanced Cross-App Cut/Paste Compatibility: Live Shell IDataObject & Lock-Free OleGetClipboard",
    itemsZh: [
      "保留系统活体 IDataObject 剪贴板：不再在右键「复制 / 剪切」返回时提前调用 OleFlushClipboard()，完整保留 Explorer / 第三方文件管理器所需的 Shell IDList Array 与 Performed DropEffect 回写通道；仅在程序正常退出时持久化刷入系统剪贴板。",
      "无锁剪贴板校验与 OLE 兜底：新增 read_ole_clipboard_file_state() 通过 COM OleGetClipboard 无锁读取校验状态，彻底避免 OpenClipboard 抢锁失败误清空 Shell 格式；备用路径同步升级为支持 CF_HDROP 与 Preferred DropEffect 的 FileDropDataObject。"
    ],
    itemsEn: [
      "Preserved Live Shell IDataObject: Stopped calling OleFlushClipboard() prematurely right after Cut/Copy so Explorer and third-party file managers retain full Shell IDList Array and Performed DropEffect support; flushes cleanly on app shutdown.",
      "Lock-Free Verification & OLE Fallback: Added OleGetClipboard-based state verification to eliminate OpenClipboard lock contention races, and upgraded fallback clipboard writes to register an OLE FileDropDataObject with Preferred DropEffect."
    ]
  },
  {
    version: "v2.4.23",
    date: "2026-12-25",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.23.exe",
    titleZh: "新增「图片预览」真缩略图视图（「图片」页签自动启用） · 修复 Win11 跨盘符复制/剪切粘贴异常",
    titleEn: "Image Preview Thumbnail View Mode (Auto-Enabled for Pictures) & Win11 Cross-Drive Copy/Cut Fix",
    itemsZh: [
      "新增「图片预览」视图模式：格子标题栏切换按钮支持「平铺 → 图片预览 → 详细信息」三态循环切换，格子右键「查看」与「设置 → 分类页签 / 独立格子」同步支持三选一，内置「图片」分类页签默认及升级均自动切换为图片预览。",
      "真实图片缩略图异步渲染：优先调用 Windows Shell 缩略图服务（支持 PNG/JPG/WEBP/HEIC/AVIF/SVG 等及 EXIF 方向矫正），并内置纯 Rust 解码回退，保留原图宽高比展示圆角图片卡片。",
      "修复 Win11 下跨盘符复制/剪切失败（GitHub #1）：为格子内系统右键菜单补全 OLE 初始化、延长菜单宿主生命周期并执行 OleFlushClipboard() 与 Preferred DropEffect 校验，解决跨盘到 D 盘找不到「粘贴」或剪切误变为复制及独立格子残留问题。"
    ],
    itemsEn: [
      "Image Preview View Mode: Title-bar view toggle now cycles Tiles → Image Preview → Details; context menu and Settings (Categories & Custom Boxes) support all three modes, and the built-in Pictures tab automatically defaults/migrates to Image Preview.",
      "Async Real Thumbnail Rendering: Extracts real aspect-ratio-preserved thumbnails via Windows Shell Thumbnail Provider (supporting PNG/JPG/WEBP/HEIC/AVIF/SVG and EXIF orientation) with image-crate fallback.",
      "Fixed Win11 Cross-Drive Copy/Cut (GitHub #1): Added OLE initialization, proper InvokeCommand host lifetime, OleFlushClipboard() persistence for CF_HDROP + Preferred DropEffect, and Pin Box auto-pruning with FolderWatch directory monitoring."
    ]
  },
  {
    version: "v2.4.22",
    date: "2026-12-25",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.22.exe",
    titleZh: "桌面格子与全部分区新建格子新增「电脑清理大师」与「搜索」标题栏快捷图标",
    titleEn: "Quick Cleaner & Search Title-Bar Icons Across Desktop Box and All Custom Boxes",
    itemsZh: [
      "新增「电脑清理大师」标题栏快捷图标：专门设计了斜向扫把 + 洁净星光 Direct2D 矢量图标，放在「搜索」和「定时提醒」中间，点击一键直达系统清理与 C 盘大文件扫描。",
      "全格子工具栏统一升级：所有新建与自定义格子标题栏同步接入「搜索」与「电脑清理大师」图标，统一排列为「搜索 · 电脑清理大师 · 定时提醒 · 切换视图 · 锁定 · 贴边 · 折叠」，无需再绕道右键或托盘。"
    ],
    itemsEn: [
      "Custom PC Cleaner Master Title-Bar Icon: Designed a crisp Direct2D sweeper-broom & sparkle vector icon placed between Search and Quick Reminder for one-click access to disk cleanup.",
      "Unified Box Toolbar: Added Search and PC Cleaner Master buttons to all new and custom boxes as well, unifying the title bar layout (Search · PC Cleaner · Reminder · View Toggle · Lock · Auto-Hide · Fold)."
    ]
  },
  {
    version: "v2.4.21",
    date: "2026-12-25",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.21.exe",
    titleZh: "区域截图（长截屏）二合一（Alt+Z）· 按住左键实时拖拽滚屏 · WPS/网页通用防切字与静态底边剥离引擎",
    titleEn: "Unified Region & Scrolling Screenshot (Alt+Z) · Live Hold-Drag Scrolling · Universal Anti-Split & Border-Trim Stitcher",
    itemsZh: [
      "区域与长截屏二合一：取消独立长截屏热键，统一升级为「区域截图（长截屏）」（快捷键 Alt+Z 与托盘统一入口）；普通区域画框松手即刻进入编辑，拉到窗口底部自动启动滚屏拼接。",
      "左键全控交互式滚屏：按住左键画框期间内部 100% 透明透视，下拉到底自动滚屏、移回框内暂停、左右随时改宽、上拉可回退已拼接内容（不可滚窗体自动保持），松开左键直接弹出标准编辑工具栏（保存 / 复制 / OCR 识字 / 翻译 / 标注，超长图支持滚轮上下预览）。",
      "跨应用通用拼接内核：升级 64 分块文字防切半校验、非阻塞画面停稳等待与静态底边/滚动条自动剥离，全面适配 WPS / Word 浅色文档、Chrome / Edge 与各类桌面客户端（最高支持 32,768 px）。"
    ],
    itemsEn: [
      "Unified Region / Scrolling Screenshot (Alt+Z): Consolidated into one effortless workflow — release after dragging for an instant frozen region shot, or pull toward the window bottom to live-scroll and stitch.",
      "Full Mouse-Hold Control: Inside the live frame stays transparent while holding Left-Click so you can resize width, pause inside the window, or pull up to rewind at any time; releasing immediately opens the standard editor (Save, Copy, OCR, Translate, Annotate, with mouse-wheel long preview).",
      "Universal Cross-App Stitch Engine: Added 64-tile stroke-aware verification, non-blocking smooth-scroll settle detection, and automatic static bottom border trimming across WPS, Word, PDF viewers, and modern browsers (up to 32,768 px tall)."
    ]
  },
  {
    version: "v2.4.20",
    date: "2026-12-25",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.20.exe",
    titleZh: "重磅新增「滚动长截屏」（默认 Ctrl+Alt+F9）· 吸顶导航栏与内嵌滚动条智能穿透拼接 · Direct2D 悬浮控制条",
    titleEn: "Scrolling Long Screenshot (Ctrl+Alt+F9) · Sticky Header & Nested Scroll Resilient Stitching · Direct2D Control HUD",
    itemsZh: [
      "新增滚动长截屏：默认快捷键 Ctrl+Alt+F9（可在 设置 → 截图 中自定义与冲突检测，托盘菜单同步提供「滚动长截屏…」入口），框选区域后自动向下滚屏并实时拼接长图，最高支持 32,768 px。",
      "抗干扰纵向拼接引擎：基于最长连续匹配带与水平修剪采样，自动穿透网页吸顶固定导航栏、固定渐变光晕与模拟区/侧栏等内嵌子滚动框（到底连判 3 帧静止后自动保存，不再提前误停）。",
      "Direct2D 主题悬浮控制面板：在选区外自动停靠极简控制条，实时显示已拼接屏数与总尺寸，鼠标移入控制条自动暂停滚屏方便点击「完成保存 (Enter)」或「取消 (Esc)」。"
    ],
    itemsEn: [
      "Scrolling Long Screenshot: Trigger via Ctrl+Alt+F9 (customizable with conflict detection in Settings → Screenshot) or tray menu; drag-select any scrollable region and automatically capture, scroll, and stitch up to 32,768 px tall.",
      "Resilient Vertical Stitcher: Uses longest-contiguous-band matching and horizontally trimmed row verification to tolerate sticky navbars, fixed backdrop glow shifts, and nested overflow containers without premature stops.",
      "Direct2D Theme-Matched HUD: Docks cleanly outside the selected region showing live frame count and stitched resolution, auto-pausing wheel scrolling on hover so Finish (Enter) or Cancel (Esc) clicks are effortless."
    ]
  },
  {
    version: "v2.4.19",
    date: "2026-12-25",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.19.exe",
    titleZh: "壁纸下载/NTP 对时零黑屏异步化 · 独立双击显隐桌面与图标（默认开启） · 新建提醒弹窗全面 Direct2D 主题化",
    titleEn: "Async Zero-Flash Wallpaper & NTP Actions · Independent Double-Click Desktop Toggle · Direct2D Quick Reminder Dialog",
    itemsZh: [
      "零黑屏异步体验：设置中「壁纸下载」、「NTP 测速」与「立即对时」全部改为后台异步执行，不再阻塞主 UI 线程引发 DWM 全屏桌面闪烁黑屏；未提权时对时优先静默触发已注册计划任务。",
      "独立双击桌面显隐与图标还原：在 设置 → 常规 中恢复并独立「双击桌面空白处隐藏所有格子并还原桌面图标（再双击恢复）」（默认开启），与「接管桌面空白处右键菜单【谨慎启用】」彻底解耦互不干扰。",
      "全窗口 Direct2D 风格统一：将点击格子闹钟弹出的「快速一次性定时提醒（倒计时）」弹窗也改造为与设置窗口一致的 Direct2D 主题圆角卡片风格。"
    ],
    itemsEn: [
      "Async Zero-Flash Settings: Moved wallpaper batch download, NTP speed probing, and time sync to background threads so the desktop overlay never stalls or flashes; non-elevated time sync silently invokes the registered NTP task when present to avoid UAC screen dimming.",
      "Independent Double-Click Desktop Toggle: Added a dedicated default-on toggle in Settings → General to double-click empty desktop space to hide all boxes and restore native desktop icons (and double-click again to restore boxes and re-hide icons), independent of right-click takeover.",
      "Unified Direct2D UI Style: Upgraded the Quick Countdown Reminder creation dialog to the same theme-matched Direct2D card design as Settings and the alarm popup."
    ]
  },
  {
    version: "v2.4.18",
    date: "2026-12-24",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.18.exe",
    titleZh: "修复一周天气预报 403 空白 · 7 日预报与实况双通道恢复",
    titleEn: "Fixed 7-Day Weather Forecast 403 Blank Issue · Dual-Channel Forecast & Live Weather",
    itemsZh: [
      "修复一周天气预报不显示：区分中国天气网 7 日预报页（去除触发 403 反爬的 Referer 头）与实况接口（保留 Referer 校验），实况温度与 7 日预报恢复秒级同步显示，并保留 Open-Meteo 兜底。"
    ],
    itemsEn: [
      "Fixed missing 7-day weather forecast: separated header handling between weather.com.cn 7-day forecast pages (omitting the WAF-triggering Referer) and live weather endpoints (keeping Referer), restoring instant 7-day forecast display with Open-Meteo fallback."
    ]
  },
  {
    version: "v2.4.17",
    date: "2026-12-24",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.17.exe",
    titleZh: "后台定时提醒（闹钟/倒计时） · 格子文件跨程序拖放 · 原生桌面级右键 · 防重叠智能贴边与 7 日预报兜底",
    titleEn: "Background Scheduled Reminders · Cross-App OLE File Drag-and-Drop · Native Desktop Context Menu · Zero-Overlap Box Arrangement",
    itemsZh: [
      "全新后台定时提醒：设置 → 一键直达后新增「定时提醒」，支持手机闹钟式 7 种重复规则（含法定工作日/调休/节假日/单双休/轮班/自定义），前 5 分钟屏幕四角（可选）显示倒计时，到点弹出设置同款主题风醒目提醒窗并响铃；每个格子标题栏新增闹钟图标支持快速倒计时。",
      "格子文件跨程序拖放：接入标准 Windows OLE CF_HDROP 拖放协议，支持把格子里的文件/文件夹直接拖入浏览器、微信、资源管理器等任意外部程序。",
      "桌面交互与原生右键重构：「接管桌面右键」默认关闭并附红字【谨慎启用】；移除桌面/格子空白处程序右键，格子内部空白处直通系统原生桌面右键，文件只弹原生右键；程序右键保留在格子标题栏。",
      "智能防重叠与紧贴对齐：主桌面格子紧贴左上角（0 缝隙），其余格子 4 px 并排同高避让，拖动重叠自动推开，桌面无空位时自动缩窄并贴边收起；便条右上角改为「＋新增 / ▾折叠 / ×隐藏」。",
      "诊断导出与天气修复：改用 SHOpenFolderAndSelectItems 彻底解决导出诊断包资源管理器无法切到前台的问题；强化热键冲突具体进程探测；7 日天气预报偶发空白时自动回落 Open-Meteo 补全。"
    ],
    itemsEn: [
      "Background Scheduled Reminders: Added Settings → Reminders with 7 mobile-alarm repeat modes (Legal Workdays with China holidays/adjusted workdays, Alternate Weekends, Shift Cycles, Custom Days), a 5-min corner countdown badge, theme-matched Direct2D alarm popup + sound, and a quick countdown button on every box title bar.",
      "Cross-App OLE File Drag-and-Drop: Implemented Windows OLE CF_HDROP DoDragDrop so files/folders in any box can be dragged directly into browsers, chat apps, and Explorer.",
      "Streamlined Context Menus: Desktop right-click takeover is now off by default with a red caution label; box empty space opens the exact native Windows Desktop menu, items show native Shell menus only, and assistant menus remain on box title bars.",
      "Zero-Overlap Flush Layout: Primary box hugs the top-left corner flush while secondary boxes align side-by-side with a 4px gap and matching height; overlapping drags push boxes cleanly or auto-dock & narrow to the top edge. Sticky notes now use + New / Fold / × Hide.",
      "Diagnostics & Weather Fixes: Switched explorer reveal to SHOpenFolderAndSelectItems + foreground restore, improved hotkey conflict process detection, and added Open-Meteo 7-day forecast fallback."
    ]
  },
  {
    version: "v2.4.16",
    date: "2026-12-24",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.16.exe",
    titleZh: "「查看」双视图（平铺 / 详细信息） · 按标签与格子独立切换 · 隐藏式极细滚动条",
    titleEn: "View Modes (Tiles / Details) · Per-Tab & Per-Box View Toggle · Auto-Hiding Scroll Indicator",
    itemsZh: [
      "桌面与格子右键「查看」升级：原「图标大小」更名为「查看」，精简为 16 / 24 / 32 / 48 / 64 px 五档尺寸，分隔线下方新增「平铺（默认）」与「详细信息（显示名称、大小、修改日期）」双视图模式。",
      "每标签 / 每格子独立视图与一键切换：合并主窗口各个分类标签（系统、程序、文档等）及每个独立格子均可单独记忆查看方式；标题栏新增一键切换按钮（网格 ↔ 列表图标），设置 → 分类 / 格子页签同步提供选项。",
      "隐藏式极细滚动条：取消常驻滚动条占位，静止时完全隐藏不遮挡任何内容，仅在滚轮滚动瞬间于最右边缘淡入 2.5 px 半透明提示条并自动淡出。"
    ],
    itemsEn: [
      "Upgraded Context-Menu \"View\": Renamed \"Icon Size\" to \"View\", streamlined sizes to 16–64 px, and added \"Tiles (default)\" and \"Details (Name, Size, Date Modified)\" modes.",
      "Per-Tab & Per-Box View Modes + Title-Bar Toggle: Every category tab and standalone box remembers its own view mode independently, with a one-click toggle button in every box title bar and matching controls in Settings → Categories & Boxes.",
      "Auto-Hiding Ultra-Thin Scroll Indicator: Removed permanent scrollbar gutter; stays completely hidden at rest and fades in briefly as a 2.5 px translucent pip only while scrolling."
    ]
  },
  {
    version: "v2.4.15",
    date: "2026-12-23",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.15.exe",
    titleZh: "双击桌面显隐与右键接管合二为一 · 兼容 UU 远程点击 · 退出同步优雅关闭传感器进程",
    titleEn: "Unified Double-Click Toggle & Desktop Menu · Remote Desktop Click Support · Clean Sensor Shutdown on Exit",
    itemsZh: [
      "桌面接管与双击显隐合二为一：默认开启显示格子与助手右键；在桌面空白处双击隐藏格子的同时自动恢复 Windows 传统桌面右键菜单，再次双击则恢复显示全部格子并重新接管助手右键（设置 → 常规已合并为单一清晰开关）。",
      "远程桌面与高分屏双击兼容：改用专用标记精确区分自家鼠标连点器与远程桌面输入，全面兼容网易 UU 远程、ToDesk、向日葵与 RDP 下的桌面双击操作，并按 DPI 自适应放宽双击容差。",
      "退出零后台残留：主程序右下角点击「退出」时，通过跨权限安全命名事件自动通知高权限硬件传感器服务（--sensor-host）同步优雅退出，无需弹窗且无进程残留。"
    ],
    itemsEn: [
      "Unified Desktop Takeover & Double-Click Toggle: Merged into a single default-enabled setting—double-clicking empty desktop hides all boxes and restores the native Windows right-click menu, while double-clicking again restores both boxes and assistant menu.",
      "Remote Desktop & High-DPI Compatibility: Tagged AutoClicker inputs directly so remote-desktop injected clicks (UU Remote, ToDesk, RDP) work seamlessly, paired with DPI-scaled double-click tolerance.",
      "Zero Background Leftover on Exit: Exiting the main app now signals the elevated --sensor-host via a cross-privilege Win32 named event to shut down gracefully without any UAC prompt."
    ]
  },
  {
    version: "v2.4.14",
    date: "2026-12-22",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.14.exe",
    titleZh: "11 国界面语言与地区化日历天气 · 双击桌面切换格子 · 120Hz 丝滑缩放滑块 · 三重桌面右键防误触（开源 GPL-3.0）",
    titleEn: "11 UI Languages & Regional Calendar/Weather · Double-Click Desktop Toggle · Smooth 120Hz Scale Slider · Triple-Verified Desktop Detection",
    itemsZh: [
      "11 国界面语言与地区化日历/天气：新增繁體中文、日本語、한국어、Español、Français、Deutsch、Português、Русский、Italiano 共 11 种界面语言（自动识别系统语言）；新增每周起始日（自动/周一/周日）、节假日地区策略（海外语言自动隐藏中国调休角标）、温度单位（°C/°F）与海外语言默认城市。",
      "双击桌面切换格子 & 不易冲突快捷键：新增「双击桌面空白区域显示或隐藏所有格子」开关（设置 → 常规），显示/隐藏格子默认热键调整为极少冲突的 Ctrl+Alt+F10；桌面空白处、格子内部及系统托盘右键菜单同步加入「接管桌面空白处右键」一键开关。",
      "三重桌面空白处防误触校验：右键与双击桌面检测升级为「窗口树归属 + Z-Order 遮挡 + 按下/抬起严格配对」三重校验，彻底解决右键文件夹窗口或第三方程序窗口时被误判为桌面空白处的问题。",
      "设置窗与滑块手感升级：修复 4K→1080p 高缩放下设置窗底部被遮挡及「保存」按钮点不动的问题；界面缩放滑块升级为 120Hz 连续浮点跟随与松手统一生效，并在透明度滑块上方补充主题搭配单行提示。",
      "清理引擎原生化 & 截图优化：使用原生 Win32 NTFS Directory Junction 与 EnumProcesses 替代外部命令调用；精简区域截图「Ctrl+A 全屏」冗余提示并补齐 SetFocus；项目正式以 GNU GPL-3.0 在 GitHub 开源。"
    ],
    itemsEn: [
      "11 Tier-1 UI Languages & Regional Calendar/Weather: Added full localization dictionaries for zh-TW, ja-JP, ko-KR, es-ES, fr-FR, de-DE, pt-BR, ru-RU, and it-IT (alongside zh-CN and en-US), plus configurable week start (Auto/Mon/Sun), regional holiday visibility, °C/°F unit toggle, and localized first-run cities.",
      "Double-Click Empty Desktop Toggle & Ctrl+Alt+F10: Added a toggle in Settings → General to show/hide all boxes by double-clicking empty desktop space, moved the default box-toggle hotkey to Ctrl+Alt+F10, and added one-click \"Take Over Empty Desktop Right-Click\" toggles across desktop, box, and tray menus.",
      "Triple-Verified Empty-Desktop Detection: Upgraded mouse hook hit-testing with strict Explorer hierarchy, Z-order occlusion, and paired button down/up checks so third-party windows and dialogs are never misidentified as empty desktop.",
      "Settings Viewport & Smooth 120Hz Scale Slider: Fixed 4K-to-1080p footer overlap and hit-clipping in Settings, upgraded the UI/text scale sliders to continuous 120Hz sub-pixel tracking with deferred DPI apply on release, and added a single-line wallpaper/opacity pairing tip.",
      "Native Cleaner APIs & Screenshot Focus: Replaced cmd.exe/tasklist calls with native Win32 NTFS Junctions and EnumProcesses; simplified region screenshot prompts and enforced SetFocus; open-sourced under GNU GPL-3.0 on GitHub."
    ]
  },
  {
    version: "v2.4.13",
    date: "2026-12-19",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.13.exe",
    titleZh: "桌面右键「隐藏桌面窗口」实时勾选指示 · 全链路二进制安全加固（VirusTotal 69/69 零误报全绿）",
    titleEn: "Live Checkmark for \"Hide Desktop Boxes\" · Full Binary Security Hardening (69/69 Clean on VirusTotal)",
    itemsZh: [
      "菜单状态清晰直观：将桌面空白处与桌面格子右键菜单中的「隐藏桌面窗口」改为带勾选状态的开关。当桌面助手窗口处于显示状态（原生桌面图标被隐藏）时自动显示勾选标记，点击隐藏桌面窗口并恢复原生图标后自动取消勾选。",
      "全面安全加固，VirusTotal 69/69 零报毒全绿：启用微软官方 Control Flow Guard 控制流防护（GUARD_CF）、PE 合法校验和（/RELEASE）与 Intel CET 影子栈兼容（/CETCOMPAT）；将全工程老旧 keybd_event 与 GetAsyncKeyState 静态导入彻底清零并升级为现代 SendInput / GetKeyState；移除清理器中触发防篡改误判的 Windows Defender 历史目录规则并改用系统动态 CRT（体积缩至 8.71 MB），首次实现 Microsoft Defender、Kaspersky、Gridinsoft 在内的全部 69 家安全引擎 0 误报全绿通过。"
    ],
    itemsEn: [
      "Clear Menu State: Changed \"Hide Desktop Boxes\" in both desktop and box right-click menus to a live checkable toggle—checked when overlay boxes are active (native icons hidden), unchecked when boxes are hidden and native desktop icons are restored.",
      "Binary Security Hardening (69/69 Clean on VirusTotal): Enabled Windows Control Flow Guard (GUARD_CF), valid PE CheckSum (/RELEASE), and CETCOMPAT; eliminated all legacy keybd_event and GetAsyncKeyState imports in favor of SendInput / GetKeyState; removed the Windows Defender folder rule from Cleaner and linked dynamically against the standard Windows CRT (8.71 MB), achieving 0/69 detections across Microsoft Defender, Kaspersky, Gridinsoft, and every other engine on VirusTotal."
    ]
  },
  {
    version: "v2.4.12",
    date: "2026-12-18",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.12.exe",
    titleZh: "新建/编辑便条焕新 Direct2D 便签卡片 · 托盘与右键新增多粘贴板风格「便条」级联管理菜单（支持加密解锁保护）",
    titleEn: "Modern Direct2D Sticky-Note Editor · Clipboard-Style Right-Click Notes Submenu with Lock Protection",
    itemsZh: [
      "新建/编辑便条界面重构：告别老旧灰色原生窗口与数字色块按钮，全面升级为无边框圆角 Direct2D 拟真便签卡片，内置 8 枚圆形马卡龙实色色卡（点选即刻实时预览换色）、带时间戳的可拖拽顶栏、柔光圆角标题与多行正文输入框、Ctrl+Enter 快捷保存及高清 DPI 自适应。",
      "多粘贴板风格右键便条管理：在桌面空白右键、桌面格子右键与系统托盘右键菜单统一新增「便条 (N)」级联子菜单，列表清晰标注每条便条的「桌面 / 隐藏」状态，鼠标悬停即可预览正文卡片并快捷执行「查看 / 编辑…」「隐藏（从桌面隐藏）」「置于桌面」与「销毁」操作。",
      "加密便条全链路解锁保护：当便条已设置密码/Windows Hello 加密且处于锁定状态时，右键级联菜单自动隐藏所有便条明文内容，无论从级联菜单还是直接右键桌面便条执行查看、隐藏、置于桌面、置顶或销毁，均强制先完成身份解锁后方可操作。"
    ],
    itemsEn: [
      "Modern Direct2D Sticky-Note Editor: Replaced the legacy gray Win32 note editor with a frameless rounded Direct2D sticky-note card featuring 8 real circular pastel color swatches with instant live color switching, a draggable tinted header with timestamp, rounded title & multiline body editors, Ctrl+Enter quick save, and live DPI scaling.",
      "Clipboard-Style Notes Submenu: Added a unified Notes (N) cascading submenu to desktop, box, and system tray right-click menus displaying desktop/hidden status badges, hover text preview cards, and one-click View/Edit, Hide from Desktop, Place on Desktop, and Delete actions.",
      "Strict Encryption Unlock Guard: When notes are encrypted and locked, plaintext is hidden in menus and every action (view/edit, hide, place on desktop, pin, delete) requires unlocking via password or Windows Hello first."
    ]
  },
  {
    version: "v2.4.11",
    date: "2026-12-18",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.11.exe",
    titleZh: "一键熄屏新增屏蔽其他按键与组合键选项 · 常规设置拆分「全局字体（支持自选系统字体）」与「界面缩放」",
    titleEn: "Screen-Off Key Blocker Option · Separate Global Font Picker & UI Scale in General Settings",
    itemsZh: [
      "一键熄屏按键拦截保护：在「设置 → 一键直达 → 一键熄屏」新增「熄屏期间屏蔽除熄屏快捷键以外的其他按键与组合键」选项。开启后熄屏期间会通过低级键盘钩子拦截 Esc、Alt+Tab、Alt+F4、Win、Win+D、Ctrl+Shift+Esc 等所有按键与组合键，仅再次按下相同熄屏快捷键才会恢复亮屏（注：Ctrl+Alt+Del 为 Windows 内核级安全注意序列，系统架构上不可被任何普通用户态程序拦截）。",
      "全局字体与界面缩放正式拆分：在「设置 → 常规」将原来的「全局字体与界面缩放」拆分为独立的「全局字体」与「界面缩放」两项配置；新增支持搜索筛选与中英文实时渲染预览的 Direct2D 系统字体选择器，可自由切换本机已安装的任意字体并独立调节全局字号（80%–160%），同时保留独立的界面缩放滑块（80%–200%）。"
    ],
    itemsEn: [
      "Screen-Off Key Blocker: Added an optional key-blocking toggle under Settings → Quick Actions → One-Click Screen Off that blocks all keys & combos (Esc, Alt+Tab, Alt+F4, Win, Win+D, Ctrl+Shift+Esc, etc.) until the exact screen-off hotkey is pressed again (Windows kernel enforces Ctrl+Alt+Del at OS level).",
      "Separate Global Font & UI Scale: Split Settings → General into an independent Global Font section (with a searchable Direct2D system font picker, live preview, and independent 80%–160% font size slider) and a dedicated UI Scale slider (80%–200%)."
    ]
  },
  {
    version: "v2.4.10",
    date: "2026-12-18",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.10.exe",
    titleZh: "「添加待办」及全应用输入弹窗焕新升级为 Direct2D 现代圆角主题样式",
    titleEn: "Modern Direct2D Theme-Matched UI for Add Todo & Input Dialogs",
    itemsZh: [
      "彻底告别传统系统灰白弹窗：将「添加待办」以及重命名窗口/页签、新建分类、便条密码等所有输入弹窗统一升级为 Direct2D 无边框圆角卡片，自动同步当前主题色板与高清 DPI 缩放。",
      "细节体验优化：加入顶部强调色标识条、圆角输入槽与占位提示、主色「确定」与悬停态按钮、标题栏拖拽移动以及 Enter 确认 / Esc 取消快捷操作。"
    ],
    itemsEn: [
      "Modernized Input Dialogs: Upgraded Add Todo, Rename, New Category, and Password prompts from legacy Win32 dialogs to frameless Direct2D rounded cards that follow your active theme palette and DPI scaling.",
      "Polished Interactions: Added accent header bar, rounded input box with cue placeholder, themed hover/primary buttons, draggable header, and Enter/Esc shortcuts."
    ]
  },
  {
    version: "v2.4.9",
    date: "2026-12-18",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.9.exe",
    titleZh: "点击日历红色「待办」徽章正下方打开待办 · 待办向上磁吸日历下方正中",
    titleEn: "Calendar \"Todo\" Badge Shortcut & Magnetic Dock Below Calendar",
    itemsZh: [
      "日历待办徽章直达：点击日历面板上的红色「X 待办」字样，现可直接打开并自动展开待办窗口，位置精确对齐到当前日历窗口正下方居中（完整适配月历、周历、当日三种视图高度与屏幕/副屏边界防溢出）。",
      "向上磁吸日历下方正中：拖动待办窗口向上靠近日历底边时，会自动磁吸停靠在日历窗口正下方居中位置；吸附后切换月历 / 周历 / 当日视图或拖动日历时，待办窗口会自动联动跟随，向远处拖出即可自由脱离。"
    ],
    itemsEn: [
      "Calendar Todo Badge Shortcut: Clicking the red \"X Todo\" pill on the Calendar now opens and unfolds the Todo panel horizontally centered directly underneath the Calendar across Month, Week, and Day views.",
      "Magnetic Dock Below Calendar: Dragging the Todo panel upward near the bottom of the Calendar magnetically snaps it centered underneath; once docked, it stays aligned automatically when switching Month/Week/Day views or moving the Calendar."
    ]
  },
  {
    version: "v2.4.8",
    date: "2026-12-17",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.8.exe",
    titleZh: "彻底修复系统 DPI 动态变化后桌面缩放失效与搜索窗画面错位",
    titleEn: "Fix Live Windows DPI Scaling Loss & Quick Search Canvas Offset",
    itemsZh: [
      "实时 DPI 探测取代启动期冻结值：将底层 DPI 获取与屏幕几何签名由 GetDpiForSystem（进程启动后冻结不变）升级为 GetDpiForMonitor 实时主屏/分屏 DPI 探测，彻底解决休眠唤醒、全屏游戏或调整 Windows 缩放（如 100%↔150%）后桌面格子与小组件不再跟随放大的问题。",
      "修复搜索窗右下角大面积留白与输入框溢出：为 Direct2D HwndSurface 加入每帧绘制前自动校验客户区像素尺寸与实时 DPI 同步，并在搜索窗、桌面覆盖层、设置窗与清理大师全面接入 WM_DPICHANGED 处理；隐藏态搜索窗在 DPI 变化后再次呼出时自动按比例调整窗口尺寸、原生输入框字体与位置。"
    ],
    itemsEn: [
      "Live Per-Monitor DPI Detection: Upgraded system DPI lookup and ScreenGuard signature from frozen GetDpiForSystem to real-time GetDpiForMonitor, fixing desktop boxes and widgets ignoring Windows DPI changes (e.g. 100%↔150%) after display wake or fullscreen games.",
      "Fixed Quick Search Canvas Offset & Input Overflow: Direct2D HwndSurface now auto-syncs client pixel size and live DPI before every frame, and WM_DPICHANGED is handled across Overlay, Search, Settings, and Cleaner — rescaling Search window bounds and native EDIT font automatically on next show."
    ]
  },
  {
    version: "v2.4.7",
    date: "2026-12-17",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.7.exe",
    titleZh: "带版本号程序自动更新后自动改回 DesktopAssistant.exe · 版本归档与 R2 滚动保留",
    titleEn: "Auto-Normalize Versioned Exe Name on Update · Per-Version R2 Archive & Download Links",
    itemsZh: [
      "带版本号程序自更新自动改名：从历史更新日志下载并直接运行带版本号的 exe（如 DesktopAssistant2.4.7.exe）后，后续触发在线自动更新时，纯 Rust 更新引擎会自动将新版本写入同目录的 DesktopAssistant.exe 并清理旧版带版本号文件，避免文件名长期停留在旧版本号。",
      "版本归档与下载链接：发布流水线自 v2.4.6 起同步归档 DesktopAssistant<版本号>.exe 至 Cloudflare R2（最多滚动保留 20 个版本 exe），并在完整更新日志页（changelog.html）附上对应版本的直接下载链接。"
    ],
    itemsEn: [
      "Canonical Filename Normalization on Auto-Update: Running a versioned executable (e.g. DesktopAssistant2.4.7.exe) and later auto-updating now replaces it with DesktopAssistant.exe in the same folder and cleans up the old versioned file.",
      "Per-Version R2 Archive & Download Links: Starting with v2.4.6, releases archive DesktopAssistant<version>.exe to Cloudflare R2 (rolling cap of 20 exe files) with direct download links on changelog.html."
    ]
  },
  {
    version: "v2.4.6",
    date: "2026-12-17",
    downloadUrl: "https://dl.xxc666.com/DesktopAssistant2.4.6.exe",
    titleZh: "修复「系统」标签默认排第一位与首启激活 · 官网更新日志拆分归档页",
    titleEn: "\"System\" Tab Default First Position & Active · Dedicated Website Changelog Archive",
    itemsZh: [
      "「系统」标签默认排在第一位并默认激活：修复旧版本升级至 v2.4.5 时「系统」标签被追加至页签列表末尾的问题（一次性配置迁移至 v30 自动将其归位至第 1 位，后续仍保留用户自定义上下排序），全新安装与重置布局默认直接激活「系统」标签。",
      "官网更新日志分页归档：官网首页现仅展示最近 10 条版本更新记录以保持页面清爽，更早的历史版本及完整更新日志独立归档至专属页面（changelog.html），支持关键词搜索与快捷筛选。"
    ],
    itemsEn: [
      "\"System\" Tab Default First & Active: Fixed an upgrade migration bug where existing users upgrading to v2.4.5 had \"System\" appended to the end of the tab list (one-time v30 migration moves it to position #1 while respecting any subsequent manual reordering), and set \"System\" as the default active tab on fresh installs.",
      "Website Changelog Archive: The homepage now displays only the latest 10 releases to stay concise, while all releases and earlier history live on a dedicated changelog page (changelog.html) with search and archive filtering."
    ]
  },
  {
    version: "v2.4.5",
    date: "2026-12-17",
    titleZh: "桌面格子新增「系统」快捷分类页签（含上帝模式等 8 项）· 全分类页签自由显示/隐藏",
    titleEn: "Built-In \"System\" Tab (This PC, God Mode & More) · Per-Tab Show/Hide Toggles",
    itemsZh: [
      "新增「系统」默认分类页签：内置 8 项高频系统入口——此电脑、网上邻居、回收站、我的文档、我的图片、我的下载、控制面板、上帝模式；采用原生 Win32 KnownFolder / PIDL API 提取高清图标并直开，完美兼容迁移到非 C 盘或 OneDrive 的用户文件夹。",
      "全分类页签显示开关：「设置 → 分类」现已为「系统」及所有其他内置/自定义分类页签新增「在桌面格子中显示此标签」复选框（默认全部显示），左侧页签列表实时标注 ☑ / ☐ 状态，可随时隐藏不常用页签或重新勾选恢复。"
    ],
    itemsEn: [
      "Built-In \"System\" Category Tab: Curates 8 Windows shortcuts — This PC, Network, Recycle Bin, Documents, Pictures, Downloads, Control Panel, and God Mode — powered by native Win32 KnownFolder/PIDL APIs with crisp 48x48 icons.",
      "Per-Tab Visibility Controls: Settings → Categories now includes a \"Show this tab in desktop box\" toggle for \"System\" and every other built-in or custom tab (all enabled by default), with live ☑ / ☐ indicators in the tab list."
    ]
  },
  {
    version: "v2.4.4",
    date: "2026-12-16",
    titleZh: "搜索索引默认提升至 500 万且可自由调节 · 首次运行一次性设置引导 · 安全引擎绿灯优化",
    titleEn: "5M Configurable Search Index · First-Run Settings Guide · Security Engine Compatibility",
    itemsZh: [
      "500 万可调索引上限：极速搜索默认最大索引条数提升至 500 万条，并在「设置 → 搜索」新增自由选择（150 万 / 300 万 / 500 万 / 800 万 / 1000 万或自定义 20–1000 万条），满足超大容量多盘用户需求。",
      "首次运行一次性引导：全新安装首次启动时自动弹出友好提示，提醒用户使用前先详细查看设置选项，点击「确定」后自动跳转至设置窗口，全生命周期仅弹出一次、绝不打扰老用户升级。",
      "安全引擎兼容性优化：系统噪音路径改由系统环境变量动态解析，消除硬编码路径字面量并优化二进制特征，保持主流安全引擎高通过率。"
    ],
    itemsEn: [
      "5M Configurable Index Limit: Raised default Quick Search capacity to 5,000,000 items and added a selector in Settings → Search (1.5M / 3M / 5M / 8M / 10M or custom 200k–10M).",
      "One-Time First-Run Guide: Brand-new installations show a single welcome prompt advising users to review Settings and automatically open Settings on OK (never re-shown or triggered for existing users).",
      "AV Heuristic Cleanup: Replaced hardcoded OS paths with dynamic environment variable detection for cleaner binary heuristics."
    ]
  },
  {
    version: "v2.4.3",
    date: "2026-12-16",
    titleZh: "修复极速搜索扫描范围漏扫（Program Files / AppData / 路径边界 / 300万索引上限）",
    titleEn: "Quick Search Scope Fix (Program Files / AppData / Path Boundaries / 3M Index Cap)",
    itemsZh: [
      "修复 Program Files 等目录搜不到文件的 Bug：移除了底层对 Program Files、Program Files (x86)、ProgramData、AppData、Windows 及 packages / temp / cache / obj 等通用目录名的硬编码排除，现可秒搜 C:\\Program Files 等软件安装目录中的全部程序与文件（WinSxS、DriverStore、%TEMP% 等由设置页排除目录透明管理）。",
      "修复路径边界误伤与隐藏配置目录漏扫：排除规则改为严格路径段匹配（排除 C:\\temp 不再误伤 C:\\template），并不再一刀切跳过 .ssh / .vscode / .config 等以点开头的目录（仍保留排除 .git / .hg / .svn / node_modules）。",
      "索引容量翻倍与盘符优先级优化：索引上限从 150 万提升至 300 万条，改为优先扫描系统 C 盘与 SSD、最后扫描大容量机械盘（防止多 TB 机械盘占满上限导致 C 盘漏扫）；同步升级缓存版本（SHU6）自动重建完整索引，同时在「搜内容」中自动过滤系统程序目录噪音文件。",
      "搜索界面细节修复：统一搜索框外框与原生输入框宽度计算，彻底修复输入框右端突出遮挡「汉字简拼音」按钮的问题；并在搜索框空态加入灰色占位提醒，引导排查排除目录设置。"
    ],
    itemsEn: [
      "Fixed Missing Files in Program Files & AppData: Removed hardcoded exclusions for Program Files, Program Files (x86), ProgramData, AppData, Windows, and generic names (packages / temp / cache / obj) so installed tools and files are fully searchable (WinSxS, DriverStore, %TEMP% remain configurable in Settings).",
      "Fixed Exclude Path Boundaries & Dot-Folders: Enforced exact directory boundary matching (excluding C:\\temp no longer skips C:\\template) and allowed .ssh / .vscode / .config while keeping .git / .hg / .svn / node_modules excluded.",
      "3M Index Cap & Drive Priority: Raised index capacity from 1.5M to 3M entries, prioritized C: and SSDs ahead of spinning HDDs, bumped cache format (SHU6) for automatic clean rebuild, and kept system-program noise out of full-text content candidates.",
      "Search Box UI Polish: Unified input frame and native EDIT geometry so it never protrudes over the Pinyin button, and added a gray placeholder hint reminding users to check Exclude Dirs in Settings."
    ]
  },
  {
    version: "v2.4.2",
    date: "2026-12-15",
    titleZh: "分辨率切换零移位（4K↔2K 游戏无损归位）· 边角智能锚点 · 防重叠重排 · 面板锁定",
    titleEn: "Resolution-Safe Layout (4K↔2K Game Recovery) · Smart Edge Anchors · Collision-Free Reflow · Widget Lock",
    itemsZh: [
      "分辨率切换彻底不移位：移除重绘期覆写配置文件的破坏性裁剪逻辑，新增「按分辨率独立布局档案」与「渲染期非破坏性边界保护」；在 4K 桌面进入 2K 全屏游戏后退出，所有格子、日历、待办、便条与资源监控 100% 精准归位不再叠在一起。",
      "边角智能锚点与副屏保护：日历、待办、监控拖动到主屏四角附近自动锚定对应边缘距离（跨分辨率稳贴边角不向中间漂移）；拖到副显示器则自动采用自由坐标，不再被拉回主屏。",
      "智能防重叠四角重排：首次启动及托盘/桌面右键「按当前屏幕智能重排窗口」统一按「左上桌面格子、右上日历→待办→便条、右下监控（任务栏上方）」排布；小分辨率纵向不足时自动收紧间距、便条错列分流并温和缩放兜底，彻底告别重叠。",
      "补齐位置锁定开关：日历、待办与资源监控面板右键菜单新增「锁定位置」，锁定时防止误拖但仍保留翻月、刷新天气、勾选待办、切网卡等日常交互。"
    ],
    itemsEn: [
      "Zero Drift Across Resolution Switches: Replaced destructive config clamping with non-destructive render bounds and per-resolution layout profiles — returning to 4K after a 2K fullscreen game restores every box, calendar, todo, note, and monitor panel verbatim.",
      "Smart Edge Anchoring & Secondary Monitor Safety: Panels placed near primary corners anchor to their exact edge margins (never drifting inward across resolutions), while secondary-monitor placements remain free and never snap back to the primary display.",
      "Collision-Free Four-Corner Reflow: First-run and tray/desktop Smart Reflow arrange Top-Left Boxes, Top-Right Calendar → Todos → Notes, and Bottom-Right Monitor (above taskbar), automatically compacting gaps, spilling overflowing notes to a side column, and gently scaling on compact screens.",
      "Lock Position Toggle: Added right-click Lock Position to Calendar, Todos, and Resource Monitor panels to prevent accidental drags while preserving normal clicks."
    ]
  },
  {
    version: "v2.4.1",
    date: "2026-12-15",
    titleZh: "新增全局网络代理设定（默认系统代理）与定时关机",
    titleEn: "Global Network Proxy (System Default / Custom) & Scheduled Shutdown",
    itemsZh: [
      "网络代理设定：在「设置 → 常规 → 软件更新」正上方新增全局网络代理配置，默认自动跟随 Windows 系统代理（系统未开代理时自动直连），也支持自定义填写 HTTP / HTTPS / SOCKS5 代理地址与一键连通性测速；配置后对软件更新、免费翻译、县区天气、必应壁纸与 WebDAV 全部联网模块统一生效。",
      "新增定时关机：在「设置 → 常规 → 软件更新」下方新增定时电源任务，支持关机 / 重启电脑 / 睡眠 / 休眠四种动作，提供「倒计时（N 分钟后）」与「指定时刻（HH:MM，支持每日重复）」两种模式。",
      "防误操作提醒与托盘联动：默认在执行前 60 秒弹出置顶倒计时提醒窗口（支持取消定时或延后 15 分钟）；定时任务运行期间系统托盘菜单顶部实时显示剩余时间并支持一键取消。"
    ],
    itemsEn: [
      "Global Network Proxy: Added proxy configuration right above Software Updates in Settings → General. Defaults to Windows System Proxy (auto-direct when no system proxy is active), and supports custom HTTP / HTTPS / SOCKS5 URLs with a 1-click connection test — applied globally across updates, translation, weather, wallpapers, and WebDAV.",
      "Scheduled Shutdown: Added scheduled power actions right below Software Updates supporting Shut Down, Restart, Sleep, and Hibernate in Countdown (after N minutes) or At Specific Time (HH:MM with optional daily repeat) modes.",
      "Safety Warning & Tray Integration: Displays a 60-second topmost warning dialog before execution (Cancel or Snooze 15m) and shows live remaining time with quick-cancel at the top of the system tray menu."
    ]
  },
  {
    version: "v2.4.0",
    date: "2026-12-15",
    titleZh: "多显示器与虚拟桌面兼容 · 整理漏项修复 · 全国县区天气 · 免费文本与截图翻译",
    titleEn: "Multi-Monitor & Virtual Desktop · Organize Fix · County Weather · Free Text & Screenshot Translate",
    itemsZh: [
      "多显示器与虚拟桌面：桌面格子、置顶收纳盒、日历、待办、加密便条与资源监控面板均支持自由拖拽到任意副显示器（兼容左右/上下及负坐标布局），并修复 Windows 虚拟桌面切换时格子偶发隐藏的问题。",
      "桌面整理漏项修复：改为读取 Windows 注册表真实 User Shell Folders 路径，彻底支持已迁移至 D 盘等非 C 盘目录或 OneDrive 接管的桌面；增加全分类兜底规则并在「立即整理」时同步重刷原生图标隐藏状态。",
      "天气升级至全国县区级：接入 Open-Meteo 地理编码与 7 天预报，支持搜索全国任意县、区、县级市及全球城镇天气，完整兼容旧版 287 城离线编码。",
      "新增免费文本翻译与截图翻译：完全免费、无需 API Key，内置 Google / MyMemory 双通道自动兜底；支持全局热键（默认 Alt+T）、托盘入口及区域截图工具栏「🌐 翻译」（Ctrl+T）自动离线 OCR 识字并弹出译文；设置页新增独立「翻译」选项（智能中英互译 / 中→英 / 英→中）。"
    ],
    itemsEn: [
      "Multi-Monitor & Virtual Desktop: Drag organizer boxes, pin boxes, calendar, todos, notes, and hardware monitor freely onto any secondary monitor (including negative coordinates), with automatic visibility recovery across Windows Virtual Desktop switches.",
      "Desktop Organize Completeness Fix: Reads actual Windows User Shell Folders registry paths (supporting moved D:\\Desktop and OneDrive Desktop folders), adds a catch-all fallback so no item is dropped, and re-applies native icon hiding on Organize Now.",
      "County/District-Level Weather: Integrated Open-Meteo geocoding and 7-day forecast so users can search any Chinese county/district or global town while keeping full compatibility with legacy 287-city codes.",
      "Free Text & Screenshot Translation: Zero API key needed with Google + MyMemory automatic fallback; supports global hotkey (default Alt+T), tray menu, and 🌐 Trans (Ctrl+T) on region screenshot toolbar using offline Windows OCR. Dedicated Settings tab for Smart Auto (ZH↔EN), ZH→EN, and EN→ZH."
    ]
  },
  {
    version: "v2.3.11",
    date: "2026-12-15",
    titleZh: "NTFS USN/MFT 极速扫描与大容量机械硬盘静默保护",
    titleEn: "NTFS USN/MFT Fast Indexing & Large HDD Quiet Protection",
    itemsZh: [
      "快速搜索接入 NTFS FSCTL_ENUM_USN_DATA 主文件表顺序直读，对标 Everything，4TB 大容量机械硬盘几秒内完成建索引，彻底告别传统递归遍历导致的硬盘狂转。",
      "新增 StorageDeviceSeekPenaltyProperty 机械硬盘自动识别，为 HDD 自动开启 Windows 低 I/O 后台礼让优先级、跳过机械盘后台内容预热，并将自动重建周期延长至 7 天。"
    ],
    itemsEn: [
      "Integrated sequential NTFS USN/MFT enumeration (FSCTL_ENUM_USN_DATA) for Everything-class indexing in seconds without thrashing large 4TB spinning hard drives.",
      "Added automatic HDD seek-penalty detection with Windows background I/O throttling, skipped background content pre-warming on HDDs, and extended auto-rebuild interval to 7 days."
    ]
  },
  {
    version: "v2.3.10",
    date: "2026-12-14",
    titleZh: "纯 Rust 原生热更新引擎与 Microsoft Defender 绿灯通过",
    titleEn: "Pure-Rust Native Updater & Microsoft Defender Clean Pass",
    itemsZh: [
      "彻底移除外部 PowerShell 更新脚本，改用纯 Rust 内置 --apply-update 原生热替换引擎。",
      "编译脚本自动同步 PE 版本资源并优化体积参数，彻底消除 Microsoft Defender (Wacatac.B!ml) 误报，VirusTotal 68/69 安全引擎绿灯通过。"
    ],
    itemsEn: [
      "Replaced external PowerShell update helper with a built-in pure-Rust --apply-update native replacer.",
      "Synced Windows PE version metadata in build.rs and tuned release profile to eliminate Microsoft Defender (Wacatac.B!ml) false positive (68/69 clean on VirusTotal)."
    ]
  },
  {
    version: "v2.3.9",
    date: "2026-12-14",
    titleZh: "加密便条锁定态拖动体验优化",
    titleEn: "Locked Encrypted Note Dragging Polish",
    itemsZh: [
      "加密便条处于锁定状态时，点击顶部标题栏区域可直接拖动调整屏幕位置，点击正文区域则触发 Windows Hello 或密码解锁，兼顾隐私防窥与桌面排版。"
    ],
    itemsEn: [
      "Locked encrypted notes can now be dragged directly by their header strip while clicking the body triggers Windows Hello / password unlock."
    ]
  },
  {
    version: "v2.3.8",
    date: "2026-12-14",
    titleZh: "在线自动更新文件占用与热替换修复",
    titleEn: "Self-Update File Lock & Hot-Swap Reliability Fix",
    itemsZh: [
      "修复后台硬件传感器子进程 (--sensor-host) 占用主程序导致更新覆盖失败 (Copy ok=False) 的问题，加入自动释放句柄、.exe.old 原子改名热替换兜底与更新后自动启动新版本。"
    ],
    itemsEn: [
      "Fixed self-update Copy ok=False failures caused by background --sensor-host file locks using clean handle teardown, atomic .exe.old rename fallback, and reliable post-update relaunch."
    ]
  },
  {
    version: "v2.3.7",
    date: "2026-12-14",
    titleZh: "全模块目录选择弹窗假死修复",
    titleEn: "Folder Picker Freeze Fix Across Settings",
    itemsZh: [
      "修复设置页修改截图保存目录、壁纸保存目录等系统目录选择器时偶发假死（未响应）的问题：主线程启动即初始化 COM STA，弹窗前自动临时解除窗口置顶并在独立 STA 线程兜底。"
    ],
    itemsEn: [
      "Resolved intermittent UI freezes when opening Windows folder pickers (screenshot/wallpaper directories) by initializing COM STA on startup, temporarily dropping topmost flags, and adding an STA worker fallback."
    ]
  },
  {
    version: "v2.3.6",
    date: "2026-12-13",
    titleZh: "游戏全屏截图无切屏、真实快门音效与单文件瘦身至 8.4 MB",
    titleEn: "Fullscreen Game Capture, Shutter Audio & ~8.4 MB Binary Slimming",
    itemsZh: [
      "游戏全屏运行（含 DX12 独占全屏）时自动静默屏蔽除全屏截图外的全局热键；全屏截图引入 DXGI 桌面复制与内嵌真实相机快门音效（shutter.wav），零弹窗、不打断不切屏。",
      "修复老板键伪装文档窗口无法显示键盘输入文字的问题；优化默认截图快捷键（区域 Alt+Z、全屏 Ctrl+Alt+X、窗口 Ctrl+Alt+Z）。",
      "通过 LTO 与尺寸优化将单文件 exe 体积由 12.1 MB 瘦身至约 8.4 MB；设置页与官网新增防爬图片 @ 问题反馈邮箱。"
    ],
    itemsEn: [
      "Suppresses non-screenshot global hotkeys during fullscreen games; added DXGI Desktop Duplication and an embedded real camera shutter sound (shutter.wav) so fullscreen captures never alt-tab DX12 games.",
      "Fixed Boss Key fake-document text visibility and updated default screenshot hotkeys (Region Alt+Z, Fullscreen Ctrl+Alt+X, Window Ctrl+Alt+Z).",
      "Slimmed single-file binary from 12.1 MB down to ~8.4 MB and added anti-bot feedback contact in Settings & website."
    ]
  },
  {
    version: "v2.3.5",
    date: "2026-12-11",
    titleZh: "新增一键纯黑熄屏、Word / WPS 老板键与开机稳定修复",
    titleEn: "One-Click Screen Off, Word/WPS Boss Key & Boot Stability Fixes",
    itemsZh: [
      "设置页新增「一键直达」模块：支持自定义热键一键纯黑熄屏（默认 Ctrl+Alt+F12，移动鼠标不亮屏）与高仿 Microsoft Word / WPS 新建文档老板键（默认 Ctrl+Alt+F11，支持真实打字输入与再按隐藏）。",
      "修复系统刚开机时资源监控计时器下溢崩溃（Instant subtraction overflow）以及设置页预览老板键窗口偶发卡死问题。"
    ],
    itemsEn: [
      "Added Quick Actions tab in Settings: One-Click Screen Off (default Ctrl+Alt+F12, mouse movement won't wake display) and realistic editable Microsoft Word / WPS Boss Key disguise (default Ctrl+Alt+F11).",
      "Fixed early-boot resource monitor Instant underflow panic and Boss Key settings preview modal deadlock."
    ]
  },
  {
    version: "v2.3.4",
    date: "2026-12-09",
    titleZh: "内置自动检查更新与一键升级",
    titleEn: "Built-In Auto Update Checker & 1-Click Upgrade",
    itemsZh: [
      "新增内置版本更新检查（默认每 7 天自动检查一次，可自由调整周期或暂不更新），支持在软件内直接下载新版本并自动覆盖重启；设置页「数据与关于」新增官网直达入口。"
    ],
    itemsEn: [
      "Added built-in automatic update checks (default every 7 days, configurable or skippable) with 1-click download and self-upgrade, plus clickable official website link in Settings."
    ]
  },
  {
    version: "v2.3.3",
    date: "2026-12-08",
    titleZh: "纯血 Rust + Win32 + Direct2D 单文件全能桌面助手定型",
    titleEn: "Pure-Rust + Win32 + Direct2D All-in-One Desktop Suite Milestone",
    itemsZh: [
      "完整原生 Rust 架构发布：桌面图标自动分类格子与置顶收纳盒、电脑清理大师（35+ 清理规则、空间分析、10 款聊天软件无损搬家、Excel/PDF 中英文报表）、毫秒级全文内容搜索、多剪贴板顺序连贴。",
      "内置三合一截图与 Windows 离线 OCR、PawnIO 内核级硬件监控、AES-256-GCM 加密便条 + Windows Hello 解锁、万年农历天气、必应每日壁纸、SNTP 对时、WebDAV 云同步与全链路中英文双语界面。"
    ],
    itemsEn: [
      "Pure-Rust milestone featuring auto-sorted desktop boxes & Pin Boxes, PC Cleaner Master (35+ cleanup rules, disk space analyzer, lossless migration for 10 chat apps, bilingual Excel/PDF reports), full-text content search, and sequential multi-clipboard.",
      "Includes 3-mode annotated screenshot + offline Windows OCR, PawnIO hardware monitor, AES-256-GCM notes with Windows Hello, perpetual lunar calendar & weather, Bing daily wallpapers, SNTP sync, WebDAV backup, and full bilingual UI."
    ]
  }
];

window.renderChangelogCards = function renderChangelogCards(host, entries, lang) {
  if (!host) return;
  const isEn = lang === "en";
  if (!entries || entries.length === 0) {
    host.innerHTML = `<div class="changelog-empty">${isEn ? "No matching release records found." : "没有找到匹配的版本更新记录。"}</div>`;
    return;
  }
  host.innerHTML = entries.map((entry) => {
    const title = isEn ? entry.titleEn : entry.titleZh;
    const items = isEn ? entry.itemsEn : entry.itemsZh;
    const latestBadge = entry.latest
      ? `<span class="changelog-badge">${isEn ? "Latest" : "最新版本"}</span>`
      : "";
    const dlHtml = entry.downloadUrl
      ? `<a class="changelog-dl-btn" href="${entry.downloadUrl}" download>${isEn ? `⬇ Download ${entry.version}` : `⬇ 下载 ${entry.version}`}</a>`
      : `<span class="changelog-no-dl">${isEn ? "No archive" : "历史包未归档"}</span>`;
    return `
      <article class="changelog-card${entry.latest ? " is-latest" : ""}" id="${entry.version}">
        <div class="changelog-head">
          <div class="changelog-ver-group">
            <span class="changelog-ver">${entry.version}</span>
            ${latestBadge}
            <span class="changelog-title">${title}</span>
          </div>
          <div class="changelog-head-right">
            ${dlHtml}
            <span class="changelog-date">${entry.date}</span>
          </div>
        </div>
        <ul class="changelog-items">
          ${items.map((it) => `<li>${it}</li>`).join("")}
        </ul>
      </article>
    `;
  }).join("");
};
