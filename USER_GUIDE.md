# 桌面助手 · Desktop Assistant — 用户使用说明书 / User Guide

> 适用版本 / Version: `v2.4.14` | 系统要求 / OS: `Windows 10 / 11 (64-bit)`  
> 官方网站 / Website: `https://xxc666.com` | 微信 / WeChat: `powerpanda`

---

## 第一部分：简体中文使用说明

### 1. 快速上手（免安装、绿色便携）
- **直接运行**：本软件为单文件绿色程序，无需安装 .NET 或任何额外运行库，双击 `DesktopAssistant.exe` 即可使用。
- **语言切换**：默认自动跟随系统语言（支持简体中文 / English），也可在 **设置 → 常规 → 界面语言** 中手动切换。
- **隐私安全**：索引、剪贴板、OCR 文字识别与系统清理均在本地完成，不上传任何个人隐私数据。

### 2. 核心功能与使用场景

#### ① 桌面凌乱 → 一运行就整齐（桌面收纳格子）
- 启动后自动将桌面上的程序、文档、文件夹、图片、压缩包、最近 7 天文件分类整理。
- 支持从资源管理器直接拖放文件进格子、批量框选、悬停或点击切换页签，也可新建自定义置顶收纳盒。
- 如需恢复查看原桌面，可在托盘菜单或设置中关闭「隐藏原生桌面图标」（软件正常退出时也会自动恢复）。

#### ② 文件找不到了 / 忘了文件名 → 极速搜索与全文内容检索
- **呼出方式**：连续轻按两下 **`Ctrl`** 键（可在设置中关闭或修改），或点击主窗口放大镜图标。
- **支持搜什么**：
  - **搜文件**：输入文件名、部分路径，或中文**全拼/简拼首字母**（例如输入 `wx` 快速找到微信）。
  - **搜内容**：切换到「搜内容」页签，输入记忆中的几个关键词，即可搜索 `.docx`、`.pdf`、`.xlsx`、`.txt`、`.md` 及代码文件**内部正文**。
  - **应用与已开窗口**：快速启动常用程序、打开系统设置或切换已打开的窗口。
  - **右侧预览**：选中结果无需打开外部软件即可预览文档正文、PDF 分页、图片与代码。

#### ③ C 盘空间不足 → 电脑清理大师 & 聊天软件无损搬家
- **打开方式**：在快速搜索框点击绿色 **「电脑清理大师」** 按钮，或通过托盘菜单打开。
- **四大功能**：
  1. **垃圾清理**：内置 35+ 项系统与常用软件清理规则（更新缓存、WinSxS、着色器缓存、浏览器与开发缓存等），带「安全推荐 / 谨慎清理」分级提示。
  2. **空间分析**：全盘扫描各目录与大文件（前 50），清晰展示各类型文件占比。
  3. **聊天数据迁移**：支持 **微信、企业微信、QQ、飞书、钉钉、Telegram Desktop、Discord、WhatsApp、Slack、Microsoft Teams**，通过系统 NTFS 目录联接无损搬到 D/E 盘，**迁移后聊天软件无需更改任何路径设置**（迁移前会自动检测进程是否退出并校验文件完整性）。
  4. **清理结果报表**：每次清理自动保存历史记录，支持查看磁盘前后对比并一键导出 `.xlsx` 表格与 `.pdf` 报告（自动跟随当前界面语言）。

#### ④ 频繁复制怕覆盖 → 多剪贴板与顺序连贴
- 后台自动记录复制过的文字片段与图片，随时回看、搜索与重新复制。
- 支持**顺序连贴**：复制多段内容后依次粘贴，适合填表与批量录入。

#### ⑤ 截图、打码与提取图片文字 → 多功能截图 + 本地 OCR
- **`Alt + Z`（区域截图）**：框选区域后可使用矩形、椭圆、箭头、画笔、荧光笔、文字、**马赛克打码**，并可点击 **「📝 识字」** 调用本地 Windows OCR 提取图片文字，或点击 **「🌐 翻译」（`Ctrl + T`）** 一键离线识字并弹出免费中英互译窗口。
- **`Alt + T`（免费快捷翻译）**：免 API Key，Google / MyMemory 双通道自动兜底，支持智能中英互译、中→英、英→中（可在「设置 → 翻译」调整模式与热键）。
- **`Ctrl + Alt + Z`（智能窗口截图）**：鼠标悬停自动识别窗口边界，左键单击或按 `Enter` 直接截取（右键或 `Esc` 取消）。
- **`Ctrl + Alt + X`（全屏截图）**：一键截取整个屏幕并自动保存/复制（游戏全屏模式下静默保存不弹浮窗打断游戏）。
- 截图引导与完成提示会在屏幕居中显示（按 1080p / 2K / 4K 自动适配字号），3 秒后平滑渐隐、5 秒自动关闭。

#### ⑥ 硬件资源监控（CPU / GPU / 内存 / 网速）
- 在桌面实时悬浮展示 CPU（温度/频率/风扇/功耗）、显卡、内存占用与实时网速曲线。
- **提示**：读取主板风扇转速与 CPU 封装温度/功耗需要系统安装 **PawnIO** 驱动；若未安装该驱动，软件会自动回落至基础监控，不影响其他任何功能。

#### ⑦ 更多贴心小工具与一键直达
- **一键熄屏（默认 `Ctrl + Alt + F12`，可自定义）**：全屏纯黑遮罩（移动鼠标不会误触亮屏），后台下载/运行不断，再次按下同一快捷键即可恢复。
- **老板键（默认 `Ctrl + Alt + F11`，可自定义）**：一键切换高仿 **Microsoft Word** 或 **WPS 文字** 新建文档界面（可在「设置 → 一键直达」选择风格），内置可自由打字的 A4 文档区，再按一次快捷键即刻隐藏恢复。
- **加密便条**：支持 AES-256-GCM 本地加密存储，并可用 **Windows Hello**（指纹/人脸/PIN）一键解锁。
- **日历与天气**：内置 1900–2100 万年农历、节假日与调休标记，支持全国县区、地级市及全球城镇实时 7 天天气搜索。
- **多显示器与虚拟桌面**：桌面格子、收纳盒、日历、便条与硬件监控均可自由拖拽至任意副显示器，并兼容 Windows 虚拟桌面切换。
- **网络代理（默认系统代理）**：在「设置 → 常规 → 软件更新」上方可配置代理，默认跟随 Windows 系统代理，也支持自定义填写 HTTP / HTTPS / SOCKS5 代理并一键测试连通性（对更新、翻译、天气、壁纸、WebDAV 全局生效）。
- **定时关机**：在「设置 → 常规 → 软件更新」下方可设定倒计时或指定时刻（支持每日重复）执行关机 / 重启 / 睡眠 / 休眠，执行前 60 秒弹出可取消/延后 15 分钟的提醒窗口，托盘菜单同步展示倒计时与一键取消。
- **每日壁纸 / NTP 对时 / WebDAV 同步**：支持必应每日壁纸与文字对比度自适应、原子钟对时以及私有 WebDAV 网盘加密备份。

### 3. 遇到问题如何反馈（一键导出诊断包）
- 右键系统托盘图标 → 点击 **「导出诊断信息…」**，会在桌面生成 `桌面助手-诊断-xxx.zip`。
- 诊断包包含各模块健康状态、硬件环境与运行日志，并已**自动脱敏隐藏密码/密钥、排除加密便条密文与壁纸图片**，可放心发送给作者排查问题。

---

## Part 2: English User Guide

### 1. Quick Start (Portable & Zero Setup)
- **Run Anywhere**: Single-file portable app for **Windows 10 / 11 (64-bit)**. No .NET or extra runtime installation required — simply double-click `DesktopAssistant.exe`.
- **Language**: Automatically detects your system language (`zh-CN` / `English`), or switch manually under **Settings → General → Language**.
- **Privacy First**: Indexing, clipboard history, offline OCR, and system cleanup all run 100% locally with zero telemetry.

### 2. Core Features

#### ① Desktop Organizer (Grid & Pin Boxes)
- Automatically groups messy desktop icons into **Programs, Documents, Folders, Images, Archives, and Recent 7 Days**.
- Drag and drop files directly from File Explorer, multi-select items, switch tabs on hover or click, and create custom pinned boxes.
- Can hide native desktop icons while running and automatically restores them on clean exit.

#### ② Instant File & Full-Text Content Search
- **Hotkey**: Double-tap **`Ctrl`** (configurable in Settings) or click the search icon.
- **Capabilities**:
  - **Files**: Instant search across hundreds of thousands of files with Pinyin/initials support.
  - **Content**: Search **inside** `.docx`, `.pdf`, `.xlsx`, `.txt`, `.md`, and source code files even if you forgot the filename.
  - **Built-in Preview**: Preview documents, paginated PDFs, images, and syntax-highlighted code side-by-side without opening external apps.

#### ③ PC Cleaner Master & Lossless Chat App Migration
- Open from the green **PC Cleaner Master** button in Search or the tray menu.
- **4 Tabs**:
  1. **Junk Clean**: 35+ safe & deep cleanup rules (Windows Update, WinSxS, GPU shader caches, browsers, dev caches).
  2. **Space Analysis**: Full-disk scan with folder drill-down, Top 50 large files, and file-type distribution.
  3. **Chat Migration**: Losslessly move data for **WeChat, WeCom, QQ, Feishu, DingTalk, Telegram Desktop, Discord, WhatsApp, Slack, and Microsoft Teams** to another drive via NTFS Junctions without reconfiguring app paths.
  4. **Clean Reports**: Persistent cleanup history with visual before/after drive bars and one-click `.xlsx` / `.pdf` export (bilingual).

#### ④ Multi-Clipboard & Sequential Paste
- Tracks copied text and image history locally for instant search, preview, and sequential form pasting.

#### ⑤ Smart Screenshot & Offline OCR
- **`Alt + Z` (Region Capture)**: Annotate with Rect, Oval, Arrow, Pen, Highlighter, Text, or **Mosaic Blur**, plus **Offline Windows OCR** to copy text from any image.
- **`Ctrl + Alt + Z` (Smart Window Capture)**: Hover to highlight windows with shadow-free bounds; click or press `Enter` to capture (`Right-click` / `Esc` to cancel).
- **`Ctrl + Alt + X` (Fullscreen Capture)**: Capture the entire screen in one keystroke (silent in fullscreen games without interrupting gameplay).
- Centered prompts scale automatically for 1080p / 2K / 4K (12pt / 14pt / 16pt), fade smoothly after 3s, and close at 5s.

#### ⑥ Hardware Resource Monitor, Quick Actions & Other Built-in Tools
- **One-Click Screen Off (`Ctrl + Alt + F12`, customizable)**: Pure-black multi-monitor blackout while apps keep running; moving the mouse will NOT wake the screen — press the same hotkey again to restore.
- **Boss Key (`Ctrl + Alt + F11`, customizable)**: Instantly shows a realistic **Microsoft Word** or **WPS Writer** new-document workspace where you can actually type; press again to hide and restore.
- Displays CPU (temp/clock/fan/power via optional **PawnIO** driver), GPU, RAM, and live network graph.
- Includes **AES-256-GCM Encrypted Notes** (with Windows Hello unlock), **Lunar Calendar & Live Weather**, **Bing Daily Wallpaper**, **SNTP Clock Sync**, and **WebDAV Sync**.

### 3. Troubleshooting (Export Diagnostics)
- Right-click the tray icon → **Export Diagnostics…** to save a redacted `.zip` package on your Desktop (passwords/tokens, encrypted note ciphertexts, and wallpapers are automatically excluded).

---

## 版权与授权 / Copyright & License
- **© 2026 PowerPanda · All rights reserved · Made by Xichen Studio**
- **WeChat**: `powerpanda` · **Website**: `https://xxc666.com`
- 本软件可免费用于个人学习与非商业日常使用（Free for personal learning & non-commercial daily use），未经授权禁止用于商业销售或盈利性分发。
