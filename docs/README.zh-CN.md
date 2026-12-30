<div align="center">

# 桌面助手 · Desktop Assistant (Rust Edition · v2.4.30)

**纯正 Rust + Win32 + Direct2D + WinRT 原生打造 · 约 11 MB 单文件绿色运行 · 零广告、零遥测、100% 本地隐私优先的 Windows 全能效率桌面。**

[English](../README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md)

[![Website](https://img.shields.io/badge/官网-xxc666.com-0EA5E9.svg)](https://xxc666.com)
[![Download](https://img.shields.io/badge/下载-最新版_Windows_x64-10B981.svg)](https://dl.xxc666.com/DesktopAssistant.exe)

</div>

> 一款软件替代「桌面整理 + Everything 搜索 + 截图贴图/录屏/OCR + 翻译 + 多剪贴板 + 加密便条 + 硬件监控 + 网络唤醒 + 鼠标连点 + 电脑清理大师 + 定时关机」十余款日常工具。

<p align="center">
  <img src="../screenshot/desktop-overview.jpg" alt="桌面助手实机总览 — 半透明桌面格子、日历天气与硬件监控" width="100%" />
</p>

---

## 实机截图

<table>
  <tr>
    <td width="50%" align="center">
      <img src="../screenshot/fast-search.jpg" alt="双击 Ctrl 极速搜索与正文预览" width="100%" /><br/>
      <sub><b>极速秒搜（双击 Ctrl）</b> — 155 万索引秒级定位，支持搜正文与右侧高亮预览</sub>
    </td>
    <td width="50%" align="center">
      <img src="../screenshot/pc-cleaner.jpg" alt="电脑清理大师" width="100%" /><br/>
      <sub><b>电脑清理大师</b> — 三级风险分级、路径逐项打开、空间分析与聊天无损搬家</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="../screenshot/settings-general.jpg" alt="5 大分组左侧导航设置窗口" width="100%" /><br/>
      <sub><b>新版 5 分组侧边栏设置</b> — 18 个设置页清爽归纳，支持磨砂主题与独立透明度</sub>
    </td>
    <td width="50%" align="center">
      <img src="../screenshot/settings-wol.jpg" alt="网络唤醒与 Tailscale 中继" width="100%" /><br/>
      <sub><b>网络唤醒（WoL）</b> — 局域网扫描、多网卡并发、Tailscale/SSH/Webhook 中继与分步指引</sub>
    </td>
  </tr>
</table>

---

## 为什么选择它？（核心爆点）

1. **极致轻量与零打扰**：纯血 Rust 编译单文件仅约 **11 MB**，冷启动毫秒级；资源监控与电脑清理大师均采用**按需加载**，平时不常驻、关闭即释放内存。
2. **真·安全接管桌面**：开启后自动隐藏 Windows 原生乱七八糟的桌面图标（退出即自动恢复）；自带**三重窗口树/Z-Order 校验的桌面空白处右键菜单**（绝不误触其他软件窗口，且支持在桌面和托盘一键取消接管）。
3. **跨分辨率 / 多显示器不乱跑**：支持 `4K` / `2K` / `1080p` 独立布局档案记忆与四角智能锚点，玩完游戏或外接副屏切回时，格子、日历与监控面板自动归位不遮挡任务栏。
4. **100% 本地隐私优先**：所有配置、便条、剪贴板、索引均保存在本地，无任何后台上传；支持自定义目录或 U 盘便携模式，换新电脑可一键备份与跨机还原。

---

## 16 大功能模块全景

- **🗂️ 桌面格子与系统分类**：内置 `系统`（此电脑/网络/回收站/文档/图片/下载/控制面板）、`程序`、`文档`、`文件夹`、`图片`、`压缩包`、`最近 N 天`、`其他` 及自定义通配符规则，支持独立固定格子、贴边自动收起、单击/双击打开切换与 10 套高颜值磨砂主题（可分别独立调节格子/待办/便条透明度、全局字体与缩放）。
- **🔍 极速全盘搜索（双击 `Ctrl`）与「搜内容」**：
  - 优先采用 **NTFS USN** 极速扫描（不让机械盘狂转），支持中文拼音与中英混合模糊匹配；
  - 支持直接搜索 `.docx / .doc / .wps / .xlsx / .xls / .pptx / .pdf / .txt / .md` 及源码正文；
  - 内置语法高亮/图片缩放/加密压缩包目录预览，并支持空格键联动 **QuickLook** 左右并排预览。
- **🧹 电脑清理大师（35 项清理 + 空间分析 + 聊天软件无损搬家）**：
  - 🟢🟡🔴 三级风险分级清理（绝不触碰浏览器密码与 Cookie）；
  - 独立多核全盘空间分析 + 大文件 Top 50 + 原生 Shell 右键菜单；
  - **微信 / 企业微信 / QQ / 飞书 / 钉钉** 聊天记录与媒体一键无损迁移（原生 NTFS 目录联接，零丢数据、异常自动回滚），支持导出带对比图表的 `.xlsx` / `.pdf` 清理报告。
- **📸 截图 + 贴图置顶 + 区域录屏（GIF/MP4）+ 离线 OCR**：
  - 区域（`Alt+Z`）、全屏（`Alt+Shift+F`）、智能窗口精确无阴影捕获（`Alt+Shift+Z`）；
  - 7 种标注工具、类 PixPin 置顶贴图、区域录屏导出 GIF/MP4、Windows WinRT 离线识字与框选区域内直接一键翻译。
- **🌐 免费免 Key 文本与截图翻译**：内置 Google + MyMemory 双通道自动兜底，无需任何 API Key；支持 `Alt+T` 快捷翻译窗与中英自动识别互译。
- **📋 多剪贴板连贴历史**：自动去重保存文本与 PNG 图片历史，支持快捷键顺序连贴与图文预览菜单。
- **🔐 AES-256-GCM 加密便条 + Windows Hello**：支持指纹 / 人脸 / PIN 解锁、闲置自动锁定、从桌面隐藏与销毁，锁定状态下支持顶部栏拖动。
- **📅 万年历 / 待办 / 全球县区天气**：
  - 1900–2100 农历与 24 节气、中国法定节假日/调休角标（海外语言自动隐藏）、日/周/月三视图切换与吸附式待办清单；
  - 支持全球城镇与全国县区 7 天天气预报，支持 `°C / °F` 与每周起始日（自动/周一/周日）自由切换。
- **📊 硬件资源实时监控**：CPU（温度/功耗/风扇，可选 PawnIO 驱动）、GPU（NVML/DXGI）、内存、网络实时曲线，支持免重启按需提权与开机计划任务静默拉起。
- **🖱️ 物理级鼠标连点器**：支持自定义开关/锁定热键、连点间隔与随机抖动。
- **🕵️ 一键直达（Word/WPS 老板键 & 纯黑熄屏）**：
  - 老板键一键伪装为高仿 Office / WPS 新建文档（甚至可以直接在里面真实打字）；
  - 一键纯黑熄屏省电防窥，可选开启**全键盘屏蔽锁**（仅再按原唤醒快捷键才恢复）。
- **🖼️ 必应每日壁纸 & 亮度自适应**：自动拉取 30–60 天历史高清壁纸，并采样壁纸亮度智能调整桌面文字对比度。
- **⏱️ SNTP 原子钟对时**：支持 Stratum 层级测速、内网 NTP 自动侦测与定时后台校时。
- **⏰ 定时电源任务、⚡ 网络唤醒 & 🌐 全局网络代理**：支持定时关机/重启/睡眠/休眠（执行前 60 秒可取消或延后 15 分钟）；完整网络唤醒（局域网 ARP 扫描、SecureOn、定时开机、托盘菜单、内置带令牌 Tailscale/HTTP 中继服务、SSH/Webhook 远程唤醒）；支持系统代理自动跟随或自定义 HTTP/HTTPS/SOCKS5，更新、翻译、天气、壁纸全局生效。
- **☁️ WebDAV 加密同步 & 跨机备份还原**：支持同步至坚果云 / Nextcloud，支持一键打包带诊断信息的脱敏排查包。
- **🌍 11 国语言界面**：支持简体中文、繁體中文、English、日本語、한국어、Español、Français、Deutsch、Português、Русский、Italiano。

---

## 构建与运行

- **运行环境**：Windows 10 / 11 (x64)
- **编译环境**：Rust stable (`x86_64-pc-windows-msvc`)

```powershell
cargo test --workspace
cargo build --release
.\target\release\DesktopAssistant.exe --self-check
```

---

## 开源协议

**© 2026 PowerPanda · Made by Xichen Studio** · 官网：[https://xxc666.com](https://xxc666.com) · WeChat: `powerpanda`

本软件基于 [GNU General Public License v3.0 (GPL-3.0)](../LICENSE) 开源协议发布，任何修改或衍生分发均须保持开源。
