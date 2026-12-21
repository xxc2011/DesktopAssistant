<div align="center">

# 桌面助手 · Desktop Assistant (Rust Edition · v2.4.14)

**纯正 Rust + Win32 + Direct2D + WinRT 打造的轻量级 Windows 桌面整理、全盘搜索、截图识字、硬件监控与系统清理工具。**

[English](../README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md)

</div>

---

## 核心特色

- **智能桌面整理与格子**：自动将桌面文件归类为悬浮 Direct2D 格子（`系统`、`程序`、`文档`、`文件夹`、`图片`、`压缩包`、`最近`、`其他` 及自定义规则/固定格子），支持贴边自动收起、多显示器与 4K/2K/1080p 分辨率自适应锚点。
- **极速搜索（双击 `Ctrl`）与「搜内容」**：
  - 高速全盘索引与中文拼音/混合模糊匹配；
  - 支持深入搜索 `.docx`、`.doc`、`.wps`、`.xlsx`、`.xls`、`.pptx`、`.pdf`、`.txt`、`.md` 与常见代码文件正文；
  - 内置语法高亮/图片缩放/压缩包预览，并支持空格键联动 **QuickLook** 左右并排预览。
- **多模式截图与离线 OCR**：区域（`Alt+Z`）、全屏（`Alt+Shift+F`）、智能窗口（`Alt+Shift+Z`）三种模式，自带 7 种标注工具、WinRT 离线识字与截图翻译。
- **电脑清理大师（按需打开、关闭即释放内存）**：
  - 35 项三级风险分级清理规则（绝不误删浏览器密码/Cookie）；
  - 多核全盘空间分析（真实扫描不跳过排除目录，支持原生右键菜单与大文件 Top 50）；
  - 微信 / 企业微信 / QQ / 飞书 / 钉钉聊天数据无损 NTFS 目录联接迁移与 `.xlsx`/`.pdf` 报表导出。
- **效率与系统工具箱**：
  - **AES-256-GCM 加密便条**（支持 Windows Hello 指纹/人脸/PIN 解锁）；
  - **多剪贴板历史**与连贴快捷键；
  - **多语言与地区化日历天气**：支持 11 种界面语言，支持每周起始日（自动/周一/周日）、节假日地区显示策略、`°C`/`°F` 温度单位切换及全球市县天气；
  - **硬件资源监控**（可选 PawnIO 驱动）、**必应每日壁纸**、**SNTP 原子钟对时**、**WebDAV 加密同步**、**Word/WPS 老板键**与**一键纯黑息屏**。

---

## 构建与运行

- **运行环境**：Windows 10 / 11 (x64)
- **编译环境**：Rust stable (`x86_64-pc-windows-msvc`)

```powershell
# 运行单元测试
cargo test --workspace

# 编译发布版
cargo build --release

# 启动自检
.\target\release\DesktopAssistant.exe --self-check
```

---

## 代码签名与开源协议

Free code signing provided by [SignPath.io](https://signpath.io/), using a certificate by [SignPath Foundation](https://signpath.org/).（免费代码签名由 SignPath.io 提供，使用 SignPath Foundation 颁发的证书。）

**© 2026 PowerPanda · Made by Xichen Studio** · 官网：[https://xxc666.com](https://xxc666.com) · WeChat: `powerpanda`

本软件基于 [GNU General Public License v3.0 (GPL-3.0)](../LICENSE) 开源协议发布，任何修改或衍生分发均须保持开源。
