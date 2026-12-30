<div align="center">

# Desktop Assistant (Rust Edition · v2.4.30)

**Built purely in Rust + Win32 + Direct2D + WinRT · Single portable ~11 MB executable · Zero ads, zero telemetry, 100% local & privacy-first all-in-one Windows desktop suite.**

[English](README.md) · [简体中文](docs/README.zh-CN.md) · [繁體中文](docs/README.zh-TW.md) · [日本語](docs/README.ja.md) · [한국어](docs/README.ko.md)

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D6.svg)](#build--run)
[![Built with Rust](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Direct2D-orange.svg)](#architecture)
[![Website](https://img.shields.io/badge/Website-xxc666.com-0EA5E9.svg)](https://xxc666.com)
[![Download](https://img.shields.io/badge/Download-Latest%20Release-10B981.svg)](https://dl.xxc666.com/DesktopAssistant.exe)

</div>

> One lightweight native app replacing a dozen daily utilities: Desktop Organizer + Everything-like Search + Screenshot/Pin/Screen Recorder/OCR + Translator + Multi-Clipboard + Encrypted Sticky Notes + Hardware Monitor + Wake-on-LAN + Auto Clicker + PC Cleaner Master + Scheduled Power Tasks.

<p align="center">
  <img src="docs/screenshots/desktop-overview.jpg" alt="Desktop Assistant Overview — Translucent Desktop Boxes, Calendar, Weather & Hardware Monitor" width="100%" />
</p>

---

## Screenshots

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/fast-search.jpg" alt="Instant Search and In-Document Preview" width="100%" /><br/>
      <sub><b>Instant Search (Double-Ctrl)</b> — 1.55M indexed items with in-document content search &amp; live preview</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/pc-cleaner.jpg" alt="PC Cleaner Master" width="100%" /><br/>
      <sub><b>PC Cleaner Master</b> — 3-tier risk cleanup, clickable locations, space analyzer &amp; lossless chat migration</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/settings-general.jpg" alt="Settings Window with 5-Group Sidebar" width="100%" /><br/>
      <sub><b>Redesigned 5-Group Settings</b> — 18 panels organized cleanly with translucent themes &amp; per-panel opacity</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/settings-wol.jpg" alt="Wake-on-LAN and Tailscale Relay" width="100%" /><br/>
      <sub><b>Wake-on-LAN &amp; Relay</b> — Multi-NIC Magic Packet, LAN scan, Tailscale/SSH/Webhook relay &amp; setup guide</sub>
    </td>
  </tr>
</table>

---

## Why Desktop Assistant?

1. **Ultra-Lightweight & Zero Background Bloat**: Single portable binary (~11 MB) with millisecond cold start. Resource Monitor and PC Cleaner Master load **strictly on demand** and release memory immediately when closed.
2. **Safe Desktop Takeover**: Automatically hides cluttered native Windows desktop icons (restoring them cleanly on exit) and provides a **triple-verified empty-desktop right-click menu** (Z-order + hierarchy + paired click check so third-party windows are never hijacked; toggleable in one click from desktop or tray).
3. **Multi-Monitor & Resolution-Aware**: Remembers independent layout profiles per resolution (`4K` / `2K` / `1080p`) with smart 4-corner anchoring—so boxes, calendar, and monitor panels stay aligned after games or external display switches without overlapping the taskbar.
4. **100% Local & Privacy-First**: All configs, notes, clipboard history, and search indexes stay on your machine. Supports custom/portable data folders and one-click cross-PC backup & restore.

---

## Full 16-Module Feature Overview

- **🗂️ Smart Desktop Boxes & Categories**: Built-in `System` (This PC, Network, Recycle Bin, Documents, Pictures, Downloads, Control Panel), `Programs`, `Documents`, `Folders`, `Images`, `Archives`, `Recent N Days`, `Other`, plus custom wildcard rules, pinned boxes, edge auto-hide, single/double-click open toggle, and 10 frosted themes with per-panel opacity, custom font, and independent UI/icon scaling.
- **🔍 Instant Search (`Double-Ctrl`) & In-Document Content Search**:
  - Prioritizes **NTFS USN** ultra-fast scanning (disk-friendly on mechanical HDDs) with Chinese Pinyin & mixed fuzzy matching.
  - Searches inside `.docx`, `.doc`, `.wps`, `.xlsx`, `.xls`, `.pptx`, `.pdf`, `.txt`, `.md`, and source code files.
  - Rich previewer with syntax highlighting, image wheel zoom, encrypted archive inspection, and optional side-by-side **QuickLook** preview on `Space`.
- **🧹 PC Cleaner Master (35+ Rules + Space Analyzer + Lossless Chat Migration)**:
  - 3-tier risk-classified cleanup (never touches browser passwords or cookies).
  - Multi-core full-disk space analyzer, Top 50 large files, and native Windows Shell context menu.
  - One-click **lossless NTFS Directory Junction migration** for WeChat, WeCom, QQ, Feishu/Lark, and DingTalk with automatic rollback and `.xlsx` / `.pdf` reports.
- **📸 Screenshot + Pin-to-Top + Screen Recording (GIF/MP4) + Offline OCR**:
  - Region (`Alt+Z`), Fullscreen (`Alt+Shift+F`), and shadow-free Smart Window capture (`Alt+Shift+Z`).
  - 7 annotation tools, PixPin-style always-on-top image pinning, region GIF/MP4 screen recording, offline Windows WinRT OCR, and one-click translation right inside the capture bar.
- **🌐 Free No-Key Text & Screenshot Translation**: Google + MyMemory dual-channel fallback with no API key required; `Alt+T` quick translator with auto language detection.
- **📋 Multi-Clipboard History**: Deduplicated text & PNG image history with sequential quick-paste hotkeys and rich preview cards.
- **🔐 AES-256-GCM Encrypted Notes + Windows Hello**: Fingerprint / face / PIN unlock, idle auto-lock, hide-from-desktop/destroy actions, and top-bar drag while locked.
- **📅 Perpetual Calendar, Todos & Global County-Level Weather**:
  - 1900–2100 lunar calendar, 24 solar terms, regional holiday policy (China workday/rest badges hidden automatically for non-Chinese locales), day/week/month views, and docked todo panel.
  - Global city & county 7-day forecast (Open-Meteo + 287-city offline table), `°C / °F` toggle, and configurable week start (`Auto` / `Monday` / `Sunday`).
- **📊 Real-Time Hardware Monitor**: CPU (temp/power/fan via optional PawnIO driver), GPU (NVML/DXGI), RAM, and live network curves, with UAC-free silent startup via scheduled task.
- **🖱️ Hardware-Level Auto Clicker**: Custom toggle/lock hotkeys, configurable interval, and random jitter.
- **🕵️ Quick Actions (Word/WPS Boss Key & Pure-Black Screen Off)**:
  - Instant Boss Key masquerading as an editable Office / WPS document.
  - Pure-black Screen Off mode with optional **full keyboard blocker** (wakes only on your exact unlock hotkey).
- **🖼️ Bing Daily Wallpaper & Brightness Adaptation**: Background sync of 30–60 days of Bing wallpapers with automatic desktop text contrast adaptation.
- **⏱️ SNTP Atomic Clock Sync**: Stratum-level latency probing, LAN NTP discovery, and background scheduled sync.
- **⏰ Scheduled Power Tasks, ⚡ Wake-on-LAN & 🌐 Global Network Proxy**: Timed shutdown/restart/sleep/hibernate (with 60s cancel/snooze prompt); full Wake-on-LAN (LAN scan, SecureOn, scheduled wake, tray menu, built-in authenticated Tailscale/HTTP relay server, SSH & Webhook relays); system-proxy auto-follow or custom HTTP/HTTPS/SOCKS5 applied across updater, translator, weather, and wallpaper.
- **☁️ WebDAV Encrypted Sync & Diagnostics**: Sync configs/notes/todos to Nutstore/Nextcloud and export redacted `.zip` diagnostic packages.
- **🌍 11 UI Languages**: `zh-CN`, `zh-TW`, `en-US`, `ja-JP`, `ko-KR`, `es-ES`, `fr-FR`, `de-DE`, `pt-BR`, `ru-RU`, `it-IT`.

---

## Architecture

| Crate / Directory | Responsibility |
| --- | --- |
| `crates/do-core` | Core models, config schema & v1–v28 migration, 10 themes, 11-language i18n engine (`assets/i18n/*.json`), AES-256-GCM notes, clipboard store, global hotkeys, Win32/Shell/Desktop layer helpers, diagnostics |
| `crates/do-services` | 287-city offline table + Open-Meteo global geocoding, 1900–2100 lunar & holiday engine, weather, Bing wallpaper, SNTP sync, WebDAV sync, hardware sensors (`SensorHost`/`SensorClient`), PC Cleaner & space scanner |
| `crates/do-search` | Embedded `pinyin.bin` + 64-bit NFA matching, `SHU5`/`CCS2` GZip index caches, parallel full-text content search, rich previewers, double-Ctrl hook |
| `crates/do-ui` | Pure Direct2D / DirectWrite UI: transparent desktop `OverlayWindow`, screenshot/pin/recorder overlay, Quick Search window, PC Cleaner Master window, 5-group 18-tab single-instance Settings window, tray menu, and dialogs |
| `src/` | Entry point (`main.rs`), single-instance mutex & CLI dispatch, main controller (`controller.rs`), and self-test suite (`selftest.rs`) |

---

## Build & Run

- **OS**: Windows 10 / 11 (x64)
- **Toolchain**: Rust stable (`x86_64-pc-windows-msvc`)

```powershell
# Run workspace unit tests
cargo test --workspace

# Build release binary (target\release\DesktopAssistant.exe)
cargo build --release

# Run smoke self-check
.\target\release\DesktopAssistant.exe --self-check
```

---

## License

**© 2026 PowerPanda · Made by Xichen Studio** · Website: [https://xxc666.com](https://xxc666.com)

This project is licensed under the **GNU General Public License v3.0 (GPL-3.0)** — see the [LICENSE](LICENSE) file for details. Any modified or derivative distribution must remain open source under GPL-3.0.
