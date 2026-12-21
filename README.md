<div align="center">

# Desktop Assistant (Rust Edition · v2.4.14)

**A lightweight, privacy-first Windows 10/11 desktop organizer, instant file & content search, screenshot OCR, hardware monitor, and PC cleaner — built purely in Rust + Win32 + Direct2D.**

[English](README.md) · [简体中文](docs/README.zh-CN.md) · [繁體中文](docs/README.zh-TW.md) · [日本語](docs/README.ja.md) · [한국어](docs/README.ko.md)

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D6.svg)](#build--run)
[![Built with Rust](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Direct2D-orange.svg)](#architecture)

</div>

---

## Key Features

- **Smart Desktop Organizer & Boxes**: Automatically groups desktop icons into floating Direct2D boxes (`System`, `Programs`, `Documents`, `Folders`, `Images`, `Archives`, `Recent`, `Other`, plus custom rules & pinned boxes) with edge auto-hide, multi-monitor support, and resolution-aware 4K/2K/1080p corner anchoring.
- **Instant Everything-like Search (`Double-Ctrl`)**:
  - Ultra-fast NTFS USN / parallel directory indexing with Chinese Pinyin & mixed fuzzy matching.
  - **In-Document Content Search**: Searches inside `.docx`, `.doc`, `.wps`, `.xlsx`, `.xls`, `.pptx`, `.pdf`, `.txt`, `.md`, and source code files.
  - **Built-in Rich Preview & QuickLook Integration**: Syntax-highlighted code, image zoom, ZIP/archive inspection, and optional side-by-side **QuickLook** preview on `Space`.
- **Multi-Mode Screenshot & Offline OCR**:
  - Region (`Alt+Z`), Fullscreen (`Alt+Shift+F`), and Smart Window (`Alt+Shift+Z`) capture with 7 annotation tools, offline Windows WinRT OCR, and instant screenshot translation.
- **PC Cleaner Master (On-Demand Module)**:
  - **35+ Junk Clean Rules** across 3 risk levels (Windows caches, browsers without touching passwords/cookies, chat & dev caches).
  - **Multi-Core Disk Space Analyzer**: Full-volume treemap/drill-down, Top 50 large files, and native Shell right-click menu.
  - **Safe Chat Data Migration**: One-click lossless NTFS Directory Junction migration for WeChat, WeCom, QQ, Feishu/Lark, and DingTalk with automatic rollback and `.xlsx`/`.pdf` reports.
- **Productivity & System Suite**:
  - **AES-256-GCM Encrypted Sticky Notes** with Windows Hello (fingerprint/face/PIN) unlock.
  - **Multi-Clipboard History** (text + PNG deduplication) with quick paste slots.
  - **Regional Calendar, Holidays & Weather**: Supports 11 UI languages (`zh-CN`, `zh-TW`, `en-US`, `ja-JP`, `ko-KR`, `es-ES`, `fr-FR`, `de-DE`, `pt-BR`, `ru-RU`, `it-IT`), configurable week start (`Auto`/`Mon`/`Sun`), regional holiday visibility, `°C`/`°F`, and global city/county weather via Open-Meteo.
  - **Hardware Resource Monitor**: CPU (optional PawnIO driver), GPU (NVML/DXGI), RAM, and network curve.
  - **Bing Daily Wallpaper**, **SNTP Atomic Clock Sync**, **WebDAV Encrypted Sync**, **Boss Key** (fake Word/WPS), **One-Key Screen Off**, and **Free Text/Screenshot Translation**.

---

## Architecture

| Crate / Directory | Responsibility |
| --- | --- |
| `crates/do-core` | Core models, config schema & v1–v28 migration, 10 themes, 11-language i18n engine (`assets/i18n/*.json`), AES-256-GCM notes, clipboard store, global hotkeys, Win32/Shell/Desktop layer helpers, diagnostics |
| `crates/do-services` | 287-city offline table + Open-Meteo global geocoding, 1900–2100 lunar & holiday engine, weather, Bing wallpaper, SNTP sync, WebDAV sync, hardware sensors (`SensorHost`/`SensorClient`), PC Cleaner & space scanner |
| `crates/do-search` | Embedded `pinyin.bin` + 64-bit NFA matching, `SHU5`/`CCS2` GZip index caches, parallel full-text content search, rich previewers, double-Ctrl hook |
| `crates/do-ui` | Pure Direct2D / DirectWrite UI: transparent desktop `OverlayWindow`, screenshot overlay, Quick Search window, PC Cleaner Master window, 16-tab Settings window, tray menu, and dialogs |
| `src/` | Entry point (`main.rs`), single-instance mutex & CLI dispatch, main controller (`controller.rs`), and self-test suite (`selftest.rs`) |

---

## Build & Run

### Requirements
- **OS**: Windows 10 / 11 (x64)
- **Toolchain**: Rust stable (`x86_64-pc-windows-msvc`)

### Build Release Binary

```powershell
cargo build --release
```

Output binary: `target\release\DesktopAssistant.exe`

### Run Tests & Self-Check

```powershell
# Run workspace unit tests
cargo test --workspace

# Run smoke self-check
.\target\release\DesktopAssistant.exe --self-check
```

---

## Code Signing & License

Free code signing provided by [SignPath.io](https://signpath.io/), using a certificate by [SignPath Foundation](https://signpath.org/).

**© 2026 PowerPanda · Made by Xichen Studio** · Website: [https://xxc666.com](https://xxc666.com)

This project is licensed under the **GNU General Public License v3.0 (GPL-3.0)** — see the [LICENSE](LICENSE) file for details. Any modified or derivative distribution must remain open source under GPL-3.0.
