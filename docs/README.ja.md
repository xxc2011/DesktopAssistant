<div align="center">

# Desktop Assistant (Rust Edition · v2.4.14)

**Rust + Win32 + Direct2D + WinRT で構築された、軽量・プライバシー重視の Windows デスクトップ整理・高速ファイル検索・スクリーンショット OCR・ハードウェア監視・PC クリーナーツール。**

[English](../README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md)

</div>

---

## 主な機能

- **スマートデスクトップ整理ボックス**：デスクトップ上のアイコンを Direct2D ボックス（`システム`、`プログラム`、`ドキュメント`、`フォルダ`、`画像`、`アーカイブ` など）へ自動分類。画面端での自動格納、マルチモニター、4K/2K/1080p 解像度変更時の位置保持に対応。
- **超高速検索（`Ctrl` キー 2 回押し）＆全文検索**：Office・PDF・Markdown・ソースコードの本文まで高速検索。内蔵プレビューおよび **QuickLook** 並列プレビューに対応。
- **マルチモードスクリーンショット＆オフライン OCR**：範囲（`Alt+Z`）、全画面（`Alt+Shift+F`）、スマートウィンドウ（`Alt+Shift+Z`）の 3 モードに加え、7 種の描画ツール、Windows WinRT OCR、無料テキスト／画像翻訳を搭載。
- **PC クリーナーマスター**：35 項目のリスク別クリーンアップ、マルチコア容量解析、大容量ファイル Top 50、チャットデータ無損失移行（`.xlsx` / `.pdf` レポート出力対応）。
- **生産性・システムユーティリティ**：AES-256-GCM 暗号化付箋（Windows Hello 対応）、マルチクリップボード履歴、11 言語 UI＆地域別カレンダー／天気（`°C`/`°F` 切替・週開始曜日設定）、ハードウェア監視、Bing 日替わり壁紙、SNTP 時刻同期、WebDAV 同期、ボスキー、ワンキー画面オフ。

---

## ビルドとテスト

```powershell
cargo test --workspace
cargo build --release
.\target\release\DesktopAssistant.exe --self-check
```

---

## ライセンス

**© 2026 PowerPanda · Made by Xichen Studio** · Website: [https://xxc666.com](https://xxc666.com)

本ソフトウェアは [GNU General Public License v3.0 (GPL-3.0)](../LICENSE) の下で公開されています。改変・再配布を行う場合は、同じく GPL-3.0 に基づきソースコードを公開する必要があります。
