# 桌面助手 · Desktop Assistant (Rust Edition · v2.4.14)

完整使用 **Rust + 原生 Win32 / Direct2D / DirectWrite / WinRT** 重写的 Windows 桌面助手工具，100% 对齐原 C# (.NET 8 / WPF) `v1.32.38` 项目的全部核心功能、数据格式、加密协议、命名管道协议与 CLI 参数；通过 `+crt-static` 静态链接 CRT，**无需安装 VC++ 运行库（`VCRUNTIME140.dll`）、无需 WebView2、无需 .NET，新电脑静默免依赖双击即用**，输出为单文件原生 Windows 可执行程序 `DesktopAssistant.exe`（仅约 8.4 MB）。

---

## 架构概览（Cargo Workspace · 47 个 `.rs` 文件 · 29,358 行）

| Crate / 目录 | 职责与核心模块 |
| --- | --- |
| `crates/do-core` | 核心数据模型、配置 v28 与 v1..v28 自动迁移（兼容注释/尾逗号 JSON + 历史回退）、10 套主题配色与壁纸亮度自适应、桌面文件扫描与分类引擎（内置规则/固定项/自定义规则/叠加页签）、待办持久化、AES-256-GCM + PBKDF2-SHA256 + DPAPI 加密便条（`DSN1`/`DSK1`/`DSH1`）、多粘贴板存储（文字+PNG SHA-256 去重与 `CF_DIB`）、全局热键解析/冲突探测/占用者定位/`WinKeyRecorderHook`、全屏截屏与 WinRT 离线 OCR、原生 Win32/Shell/桌面图层/目录监听与诊断打包 |
| `crates/do-services` | 287 个中国地级市离线表、1900–2100 农历/干支/生肖/24 节气/节日引擎、2025–2027 国办休假与调休表、weather.com.cn 天气抓取（GBK 兼容与本地缓存）、必应每日壁纸抓取/清理/切图与壁纸亮度采样、SNTP v3 对时（含 Stratum 层级）+ 内网 NTP 侦测 + `Schedule.Service` COM 计划任务、WebDAV 同步、双线程 STA Shell 图标提取器（3 级降级）、剪贴板实时监听与连续粘贴 Hook、WinRT Windows Hello 验证、硬件资源监控（CPU/PDH/热区、NVML/DXGI GPU、内存、网卡流量、`SensorHost`/`SensorClient` 命名管道）、**电脑清理大师引擎（`cleaner.rs`：35 项系统/软件清理规则、长期报表持久化、原生 `.xlsx`/`.pdf` 导出与聊天软件 NTFS 目录联接安全迁移）** |
| `crates/do-search` | 零依赖内置极速全盘搜索：内嵌 `pinyin.bin` + `LCMapStringEx` 繁简转换 + 64-bit NFA 拼音与中英混合匹配、精确兼容 `SHU5` GZip 索引缓存、`FindFirstFileExW` 全盘扫描（含 USB 识别与云盘防触发）、双阶段位图 + Lertaro 相关度评分 + 多级父目录补全、`rayon` 并行全文内容搜索、**毫秒级层次化空间占用与文件类型统计引擎（`analyze_wiztree` / 跨盘目录定位）**、系统工具/开始菜单/绿色软件/38 项 Windows 设置/已开窗口目录、多格式异步富预览（代码/文本/图片/ZIP/OOXML/WinRT PDF）、双击 Ctrl 钩子与工作集内存回收 |
| `crates/do-ui` | 全自绘 Direct2D / DirectWrite UI：`UpdateLayeredWindow` 透明穿透桌面 `OverlayWindow`（5 大桌面组件：分组主格子/独立格子、日期与天气面板、待办面板、彩色便条卡、硬件资源监控面板；支持拖拽、缩放、多选框选、拖入文件、Z 序守护与原生 Shell 右键菜单）、多显示器冻结截图与 7 种标注工具 + 全屏截图/智能窗口截图（DWM 无阴影边界识别 + 3 秒悬浮提示 + WinRT 识字）、独立快速搜索窗（原生中文 IME 输入框、5 模式页签、筛选条、可拖分割线、列表/网格、代码语法着色/Office/PDF 预览）、**按需加载独立窗口「电脑清理大师」（`cleaner_window.rs`）**、完整 13 页签设置窗、托盘图标与菜单、便条编辑/解锁/配置位置等原生对话框 |
| `src/` | 程序入口（`main.rs`）、单实例互斥与 CLI 分发、总控事件循环（`controller.rs`）以及全部 15 套自动化自检（`selftest.rs`） |

---

## 数据格式与向后兼容

所有磁盘数据与通信协议均与原 C# v1.32.38 保持完全兼容，可直接无缝接管既有数据目录：

- 配置与多语言：`config.csharp.json`（Schema v29，支持自动从 v1..v28 迁移；`general.language` 默认 `auto`，启动时自动检测系统语言，支持 `zh-CN` 简体中文与 `en-US` 英文，未匹配系统语言时默认英文）、`location.json`
- 便条与加密：`notes.json`、`notes.dat`（`DSN1`）、`notes.key`（`DSK1`）、`notes.hello`（`DSH1`）、`notes.meta.json`
- 待办与剪贴板：`todos.json`、`clipboard.json`、`clipboard_imgs/*.png`
- 搜索索引与词库：`search_index.bin`（`SHU5` GZip）、`content_index.bin`（`CCS2` GZip 文档正文预热缓存）、内嵌 `assets/pinyin.bin`
- 清理历史报表：`cleaner_reports/report_*.json`（每次清理自动长期归档，可在窗口内回看与批量删除）
- 传感器命名管道：`\\.\pipe\DesktopOrganizer.Sensors.v1`（NDJSON）
- 计划任务：`DesktopOrganizer-NtpSync`、`DesktopOrganizer-SensorHost`

---

## 使用说明与特色功能（操作指南）

### 1. 桌面格子与便捷操作
- **打开方式（默认双击，可切换单击）**：可在「设置 → 常规 → 启动与运行」勾选 **「单击直接打开桌面格子里的文件/文件夹（默认双击）」**；默认不勾选，保持标准双击打开与多选/拖拽习惯。
- **贴边自动收起 & 鼠标滚轮**：支持桌面格子贴边自动收起与滚轮翻页，标题栏悬停显示功能提示；右键菜单与多粘贴板菜单支持全彩图片缩略图与宝石蓝高亮文本预览卡片，点菜单外任意位置自动关闭。

### 2. 设置窗口使用说明
- **保存立即生效且不关闭窗口**：在设置窗口点击底部 **「保存」** 会立即写入配置并同步生效到桌面格子、主题、缩放与快捷键，设置窗口保持开启方便继续微调；点击右上角 **「×」**（或底部「关闭 / 取消」/ `Esc`）才关闭窗口，未点保存的新改动不会写入。
- **搜索设置直观管理**：在「设置 → 搜索」可直接查看并增删 **已排除目录**、**额外目录 / 便携软件目录** 以及 **已跳过后缀** 标签；点击「刷新磁盘」会实时显示卷数量与盘符反馈。
- **跨电脑便携备份与一键还原（「设置 → 数据与关于」）**：支持一键备份网格布局与格子定义（自动剔除本机文件路径与格子内固定文件列表，换到公司或新电脑还原后保留自定义格子框架且不带坏路径）、全部全局设置、便条数据（含加密密钥与元信息）、待办以及 **粘贴板历史与图片（`clipboard.json` + `clipboard_images/`）**；支持自定义 **备份存放目录**、**保留记录数（1–100 个）** 与 **还原备份**，并在新电脑按当前屏幕分辨率自动贴靠四角（**桌面格子左上角、日历右上角、资源监控右下角且不遮挡任务栏**）。底部同时展示 `© 2026 PowerPanda · All rights reserved · Made by Xichen Studio`（`WeChat: powerpanda`）版权声明。

### 3. 极速搜索（双击 `Ctrl` 唤起）与「搜内容」
- **具体路径与预览联动**：结果列表同时展示文件/应用完整路径、居中高亮的命中片段与底部路径状态栏；右侧预览区支持文本/代码高亮、多页 PDF、Office 文档、压缩包流式目录查看（含 `🔒` 加密条目标记，支持任意体积 `.zip`）及 **图片预览区滚轮缩放（`0.25× ~ 5.0×`，双击复位）**。右键菜单支持打开、定位所在文件夹、复制路径/文件名与弹出系统 **「属性」** 面板。
- **空格键联动 QuickLook（自动搜索发现 / 自启并排 / 可选开关）**：程序启动后会自动结合搜索索引、运行进程与常规安装路径检测系统中的 **QuickLook**；若检测到 QuickLook（或您在「设置 → 搜索」手动指定了 QuickLook 所在目录），设置页将自动显示 **「空格键使用 QuickLook 并排预览」** 开关，供您自由勾选是否启用：
  - **已勾选 QuickLook**：在搜索列表中点选文件或目录后按 **空格键（`Space`）**，若 QuickLook 未运行会**自动为其后台启动并加载完成再打开预览**，同时将搜索窗口排布在屏幕**左侧（约 45% 宽）**、QuickLook（或关联的 WPS 预览窗）并列平铺在屏幕**右侧（约 55% 宽）**，保持搜索框可见方便随时在左侧换选文件；
  - **取消勾选或未安装 QuickLook**：按空格键直接使用程序内置右侧预览面板正常预览，列表选中位置与滚动位置保持不变（按 `Ctrl+F` 或点击上方输入框可继续输入关键词）。
- **「搜内容」格式支持与分池优化**：默认采用三层分池优先扫描常用文档与源码，避免海量程序运行日志（`.xml`/`.log`/`.ini`/`.tsv`）挤占文档名额并兼顾秒级响应：
  - **Word / WPS**：`.docx`、`.doc`、`.wps`（自动识别 ZIP OOXML / OLE2 UTF-16LE 与 GB18030 / RTF / Word XML 格式与 WPS 路径大小写差异，扫描正文、页眉页脚与表格）；
  - **Excel / WPS 表格**：`.xlsx`、`.xls`、`.et`、`.csv`（支持 `sharedStrings`、内联单元格与旧版二进制字符提取）；
  - **PPT / WPS 演示**：`.pptx`、`.ppt`、`.dps`；
  - **PDF 文档**：`.pdf`（内置流解压与多字体 `/ToUnicode` CMap 解析，兼容各版本 Word / WPS 导出的中英文 PDF；纯扫描图片型 PDF 除外）；
  - **纯文本与源码**：`.txt`、`.md`、`.markdown`、`.rtf` 以及 `.cs`、`.rs`、`.py`、`.js`、`.ts` 等常见源代码文件（自动兼容 UTF-8 / UTF-16 / GB18030）；如需定向搜索 `.xml` 等其他文本后缀，可在输入框加上 `ext:xml 关键词`。

### 4. 多模式截图（区域 / 全屏 / 智能窗口）
- **三种模式独立快捷键**（均可在「设置 → 截图」自定义并参与全局冲突检测，系统托盘菜单同步提供快捷入口）：
  - **区域截图**（默认 `Alt+Z`）：多显示器冻结选区、7 种标注工具（矩形/椭圆/箭头/画笔/荧光笔/文字/马赛克）及离线 WinRT 识字（OCR）。
  - **全屏截图**（默认 `Alt+Shift+F`）：一键截取全屏并按配置自动存盘/写入剪贴板，完成后在屏幕右上角弹出非抢焦点悬浮提示（3 秒后自动消失，点击可提前关闭）。
  - **智能窗口截图**（默认 `Alt+Shift+Z`）：按窗口 Z 序与 DWM 无阴影精确边界自动过滤隐身/最小化窗口，鼠标移动实时高亮悬停窗口并展示窗口标题与像素尺寸；左键单击（或按 `Enter`）一键截取并弹出 3 秒完成提示，右键或 `Esc` 取消。

### 5. 电脑清理大师（按需模块化引擎，关闭即卸载释放内存）
- **按需加载、零常驻内存**：程序启动时不运行、不扫描、不占任何内存或后台线程；仅在用户从以下任一入口点击打开时按需拉起独立窗口，**关闭窗口后即刻销毁渲染资源并回收工作集内存**：
  1. **桌面空白处右键菜单** → `电脑清理大师…`；
  2. **极速搜索窗口顶部标签栏** → `已开窗口` 右侧绿色 **`电脑清理大师`** 按钮；
  3. **系统托盘菜单** → `电脑清理大师…`。
- **四大核心页签详解**：
  1. **「垃圾清理」**（综合参考 Dism++ 与 CCleaner 经典规则，共 35 项 Win10/Win11 与常用软件清理项）：
     - **先扫描、后清理**：打开窗口即逐项实时扫描，顶部展示扫描进度条、每项实时刷新占用大小与文件数，底部汇总「已扫描总计」与「已勾选预计释放」，支持鼠标滚轮、拖拽右侧滚动条与键盘翻页浏览。
     - **三级风险管控与后果告知**：
       - 🟢 **安全推荐（默认勾选）**：用户/系统临时文件、WER 错误报告、**蓝屏全量内存转储 (`MEMORY.DMP`)**、**Chkdsk 磁盘修复碎片 (`FOUND.000`)**、**Windows 应用商店与 UWP 缓存**、**字体渲染缓存 (`FontCache`)**、CBS/DISM/Panther 日志、缩略图/图标缓存、DirectX/NVIDIA/AMD/Intel 着色器缓存、传递优化缓存、Defender 扫描历史、INetCache/遥测日志、Edge/Chrome/Firefox/国产浏览器缓存（**绝不触碰 Cookie、登录态、密码与书签**）、跨盘自动定位的微信/QQ 临时缓存、WPS/Office 缓存、钉钉/飞书/企微缓存、网易云/QQ音乐/B站/剪映缓存、VS Code/Cursor/JetBrains 缓存、Steam/Epic/战网缓存。
       - 🟡 **谨慎清理（默认不勾选）**：**过时的 Windows 升级安装程序 (`$WINDOWS.~BT / ~WS / $WinREAgent`)**、快速访问历史、Windows 更新下载缓存、`Prefetch` 预读取、清空所有磁盘回收站、`WinSxS` 被取代组件清理（调用 `DISM /StartComponentCleanup`）、MSI `$PatchCache$`、浏览器历史记录、`npm/pip/NuGet/Gradle/Cargo` 包缓存、Adobe 媒体与峰值缓存。
       - 🔴 **高危慎清（默认不勾选）**：`C:\Windows.old` 旧版系统回退备份、`C:\hiberfil.sys` 休眠镜像（`powercfg /h off`）、智能定位迁移路径的「下载」目录安装包/镜像、微信 `FileStorage` 聊天图片/视频/文档、QQ `FileRecv` 接收文件与群聊媒体。
     - 右侧详情面板清晰展示每项的 **作用说明、危险程度、清理后果与实际命中路径**；点击「立即清理」时，凡勾选了谨慎或高危项目，均强制弹窗逐条列出具体后果，经您二次确认后才执行清理。
  2. **「空间分析」**（独立多核并行全量实扫引擎 `space_scanner.rs`，**不排除任何真实文件与目录**）：
     - 与日常文件搜索相互独立，**不受搜索排除目录与忽略后缀限制**，直接通过 Win32 `FindFirstFileExW` + `rayon` 并行扫描真实磁盘，完整统计 `Windows`、`AppData`、`Program Files`、`ProgramData`、`hiberfil.sys`、`pagefile.sys`、`node_modules`、`Windows.old` 等全部真实占用（仅跳过符号链接/目录联接以防重复计数），关闭窗口即彻底卸载释放内存。
     - 支持按盘符切换（`C:\` / `D:\` / … / `全部磁盘`）、**目录树逐层下钻（双击进入子目录 / 返回上一级）**、**大文件 Top 50** 视图、每项可视化占用比例进度条，以及右侧 **8 类文件类型空间分布图**。
     - **原生 Windows 右键菜单**：右键任意文件或文件夹即可直接弹出系统原生 Shell 右键菜单（支持删除、重命名、属性、第三方压缩工具扩展等），执行删除或移入回收站后**毫秒级剪枝重算目录占用并即时刷新界面**。
  3. **「聊天数据迁移」**（微信 / 企业微信 / QQ / 飞书 / 钉钉聊天图片、视频与文档一键安全迁移）：
     - 自动全盘识别 `WeChat Files` / `xwechat_files`、`WXWork`、`Tencent Files`、`LarkShell` / `Feishu`、`DingTalk` 数据目录，实时显示占用大小、文件数、进程运行状态及是否已迁移。
     - **三步零丢数据保障机制**：① 自动检测对应聊天软件是否已退出并校验目标分区剩余空间充足 → ② 原数据全程只读，完整复制到目标分区并逐一校验文件数与字节数 → ③ 重命名临时备份并通过 `mklink /J` 创建 NTFS 目录联接（无需管理员权限，聊天软件免改任何设置、所有历史图片/视频/文档无缝秒开），验证联接生效后再释放原盘旧备份；任一环节异常立即自动回滚。**迁移完成后会自动生成并长期保存「聊天数据迁移报表」**，展示原路径、目标路径、完整性校验结果及源盘/目标盘迁移前后图形化空间对比，并支持导出 Excel（`.xlsx`）与 PDF（`.pdf`）。
  4. **「清理结果报表」**（统一管理**垃圾清理报表**与**聊天数据迁移报表**）：
     - **图形 + 文字磁盘空间对比**：每个固定磁盘以双横条图形（灰色=清理/迁移前已用、蓝色=清理/迁移后已用、**亮绿色=本次释放空间**）配合精确数值与百分比，直观展示操作前后变化，下方列出逐项清理明细或迁移步骤审计记录。
     - **自动长期归档与批量管理**：每次清理或聊天数据迁移结束后自动保存报表至 `cleaner_reports/`，左侧历史报表栏带 `[清理]` / `[迁移]` 徽章方便区分回看，并支持勾选多份后 **全选 / 清空 / 批量删除**。
     - **一键导出 Excel / PDF**：底部支持 **「复制文本」**、**「导出 Excel (.xlsx)」**（原生 OOXML 带样式表格，Excel/WPS 直接打开）与 **「导出 PDF (.pdf)」**（内嵌可视化前后对比柱状图与明细表）。

### 6. 独立按需提权与开机静默拉起（免重启主程序）
- **主程序零重启**：程序所有需要管理员权限的功能（**资源监控传感器 `--sensor-host`**、**电脑清理大师系统项清理 `--cleaner-clean`**、**NTP 系统校时 `--ntp-sync`** 与 **计划任务注册 `--ntp-task` / `--sensor-task`**）均采用**独立后台提权子进程**执行，授权后立即生效且主程序全程无需退出或重启，并已加固跨权限管道安全描述符（`Medium-IL` 主进程可无障碍读取 `High-IL` 传感器管道）。
- **开机静默免 UAC 拉起**：在资源监控或 NTP 设置中完成一次计划任务注册后，每次启动或开机时后台会自动通过系统计划任务静默拉起高权限传感器与对时服务，**无需再次弹出 UAC 授权提示**。

### 7. 桌面右键开关、必应 30 天壁纸同步与 NTP 层级测速
- **桌面空白右键快捷开关**：右键菜单直接提供 **「显示日期与天气」**、**「资源监控」** 与 **「开机自动启动」** 勾选开关，以及 **「电脑清理大师…」** 入口。
- **必应每日壁纸两阶段后台同步**：启动时先秒级拉取并应用今日壁纸，随后在后台线程低频下载补齐完整 `history_days`（默认 30 天，最高 60 天），全程不阻塞主界面运行。
- **NTP 服务器测速与 Stratum 层级显示**：在「设置 → NTP 对时」点击「测速（含内网侦测）」后，内置、自定义与内网发现的 NTP 服务器均同步显示 RTT 延迟与 **Stratum 层级**（如 `18 ms · Stratum 2 (二级)`、`Stratum 1 (一级主时钟)`）。

---

## 构建与运行

### 环境要求与运行库说明
- Windows 10 / 11 (x64)
- **静默免依赖运行**：程序已静态链接 CRT（`+crt-static`），**无需安装 VC++ 运行库（`VCRUNTIME140.dll`）、无需 WebView2、无需 .NET**，拷到新电脑双击直接静默启动（仅依赖 Windows 系统自带组件 `d2d1.dll` / `dwrite.dll` / `dxgi.dll` / `pdh.dll`）；仅当检测到本机配有 **NVIDIA 显卡** 且缺失驱动组件 `nvml.dll` 时，才会友好提示前往 NVIDIA 官网安装驱动（非 N 卡电脑不作任何提示）。
- （可选）若其他外部软件需要微软 VC++ 2015–2022 (x64) 运行库，官方直链为：https://aka.ms/vs/17/release/vc_redist.x64.exe
- 开发编译环境：Rust toolchain (`x86_64-pc-windows-msvc`，已验证于 Rust 1.93.1)

### 编译发布版（单文件）

```powershell
cargo build --release --workspace
```

输出可执行文件：`target\release\DesktopAssistant.exe`（零外部 DLL/运行时依赖）。

### 运行测试与自检

```powershell
# 1. 运行 Cargo 单元测试
cargo test --workspace

# 2. 运行全部 16 套端到端自检（132 项检查，完全隔离在临时目录，不触碰用户真实数据）
Start-Process -FilePath .\target\release\DesktopAssistant.exe -ArgumentList '--selftest-all' -Wait

# 3. 启动自检
Start-Process -FilePath .\target\release\DesktopAssistant.exe -ArgumentList '--self-check' -Wait
```

### 常用命令行参数与环境变量

| 参数 / 环境变量 | 说明 |
| --- | --- |
| `--self-check` | 执行启动冒烟自检并写入 `%TEMP%\desktop-organizer-cs-selfcheck.json` |
| `--selftest-all` | 运行全部 15 套自检（也支持单项：`--selftest-hotkey`、`--selftest-notes`、`--selftest-clipboard`、`--selftest-screenshot`、`--selftest-search`、`--selftest-ntp`、`--selftest-holiday`、`--selftest-unlock`、`--selftest-diag`、`--selftest-watch`、`--selftest-config-location`、`--selftest-startup`、`--selftest-stall`、`--selftest-monitor`、`--selftest-sensor`） |
| `--probe-sensors` | 探测当前硬件传感器状态（CPU/GPU/内存/网络/管道） |
| `--probe-hotkey <spec>` | 探测指定快捷键是否被其他程序占用 |
| `--ntp-sync [--data <dir>]` | 提权静默执行一次 SNTP 系统对时 |
| `--sensor-host` | 启动提权后台硬件传感器命名管道服务 |
| `--register-ntp-task` / `--unregister-ntp-task` | 注册/删除 SYSTEM 后台 NTP 计划任务 |
| `--register-sensor-task` / `--unregister-sensor-task` | 注册/删除提权传感器自启计划任务 |
| `--export-diag` | 导出脱敏诊断包 `.zip` |
| `DO_DATA_DIR` | 覆盖数据目录（调试/沙箱隔离用） |
| `DO_ALLOW_MULTI=1` | 允许同时运行多个实例 |
| `DO_DRYRUN=1` | 安全模式（跳过壁纸覆盖等系统副作用） |

---

## 版权与使用许可

**© 2026 PowerPanda · All rights reserved · Made by Xichen Studio**
**WeChat: powerpanda**

本软件面向个人学习与日常非商业用途免费开放使用与分享（Free for personal and non-commercial use），未经作者授权禁止用于商业销售或盈利性分发。
