<div align="center">

# 桌面助手 · Desktop Assistant (Rust Edition · v2.4.14)

**以純粹 Rust + Win32 + Direct2D + WinRT 打造的輕量級 Windows 桌面整理、全磁碟搜尋、截圖辨識文字、硬體監控與系統清理工具。**

[English](../README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md)

</div>

---

## 核心特色

- **智慧桌面整理與方格**：自動將桌面檔案歸類為懸浮 Direct2D 方格（`系統`、`程式`、`文件`、`資料夾`、`圖片`、`壓縮檔`、`最近`、`其他` 及自訂規則/釘選方格），支援靠邊自動收起、多螢幕與 4K/2K/1080p 解析度自適應錨點。
- **極速搜尋（連按兩下 `Ctrl`）與內文檢索**：支援全磁碟高速索引、繁簡與拼音模糊比對，深入搜尋 Office、PDF、Markdown 與程式碼檔案內容，並可搭配 **QuickLook** 並排預覽。
- **多模式截圖與離線 OCR**：支援區域（`Alt+Z`）、全螢幕（`Alt+Shift+F`）、智慧視窗（`Alt+Shift+Z`）截圖，內建 7 種標註工具、WinRT 離線文字辨識與截圖翻譯。
- **電腦清理大師**：提供 35 項三級風險分級清理、多核心磁碟空間分析、大檔案 Top 50 與通訊軟體資料無損遷移（含 `.xlsx`/`.pdf` 報表匯出）。
- **效率與系統工具箱**：AES-256-GCM 加密便條（支援 Windows Hello 解鎖）、多剪貼簿歷史、11 國介面語言與地區化日曆/天氣（`°C`/`°F` 切換、每週起始日與假日顯示設定）、硬體監控、Bing 每日桌布、SNTP 校時、WebDAV 同步、老闆鍵與一鍵純黑熄屏。

---

## 建置與執行

```powershell
cargo test --workspace
cargo build --release
.\target\release\DesktopAssistant.exe --self-check
```

---

## 版權與開源授權

**© 2026 PowerPanda · Made by Xichen Studio** · 官方網站：[https://xxc666.com](https://xxc666.com)

本軟體依據 [GNU General Public License v3.0 (GPL-3.0)](../LICENSE) 開源授權條款發布，任何修改或衍生散布均須維持開源。
