<div align="center">

# Desktop Assistant (Rust Edition · v2.4.14)

**순수 Rust + Win32 + Direct2D + WinRT로 제작된 가볍고 개인정보를 최우선으로 하는 Windows 바탕화면 정리, 고속 파일·본문 검색, 스크린샷 OCR, 하드웨어 모니터 및 PC 클리너 도구입니다.**

[English](../README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md)

</div>

---

## 주요 기능

- **스마트 바탕화면 정리 박스**: 바탕화면 아이콘을 Direct2D 플로팅 박스(`시스템`, `프로그램`, `문서`, `폴더`, `사진`, `압축 파일` 등)로 자동 분류하며, 화면 가장자리 자동 숨김, 다중 모니터 및 4K/2K/1080p 해상도 자동 위치 보정을 지원합니다.
- **초고속 검색 (`Ctrl` 두 번 누르기) & 본문 검색**: Office, PDF, Markdown 및 소스 코드 내부 텍스트까지 검색하며, 내장 미리보기와 **QuickLook** 나란히 보기 연동을 지원합니다.
- **다중 모드 스크린샷 & 오프라인 OCR**: 영역(`Alt+Z`), 전체 화면(`Alt+Shift+F`), 스마트 창(`Alt+Shift+Z`) 캡처와 7가지 주석 도구, WinRT 오프라인 OCR, 무료 텍스트/스크린샷 번역을 제공합니다.
- **PC 클리너 마스터**: 3단계 위험도 기반 35개 이상 정리 항목, 멀티코어 디스크 공간 분석, 대용량 파일 Top 50, 메신저 데이터 무손실 이전(`.xlsx`/`.pdf` 보고서 내보내기).
- **생산성 및 시스템 도구**: AES-256-GCM 암호화 메모(Windows Hello 지원), 다중 클립보드 기록, 11개 언어 UI 및 지역별 달력·날씨(`°C`/`°F` 전환 및 시작 요일 설정), 하드웨어 모니터링, Bing 일일 배경화면, SNTP 시간 동기화, WebDAV 동기화, 보스 키, 원클릭 화면 끄기.

---

## 빌드 및 실행

```powershell
cargo test --workspace
cargo build --release
.\target\release\DesktopAssistant.exe --self-check
```

---

## 라이선스

**© 2026 PowerPanda · Made by Xichen Studio** · Website: [https://xxc666.com](https://xxc666.com)

이 프로젝트는 [GNU General Public License v3.0 (GPL-3.0)](../LICENSE) 라이선스에 따라 배포됩니다. 수정하거나 파생 버전을 배포할 경우 반드시 GPL-3.0에 따라 소스를 공개해야 합니다.
