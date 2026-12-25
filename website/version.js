window.__DA_VERSION__ = {
  "version": "2.4.19",
  "url": "https://dl.xxc666.com/DesktopAssistant.exe",
  "download_url": "https://dl.xxc666.com/DesktopAssistant.exe?v=2.4.19",
  "notes_zh": "1. 彻底消除设置页操作导致桌面闪黑的问题：壁纸下载、NTP 测速与系统对时全面升级为后台异步执行（不阻塞主 UI 线程），且对时优先静默触发已注册提权任务避免 UAC 黑屏闪动；2. 独立恢复「双击桌面空白处隐藏所有格子并还原桌面图标（再双击恢复）」开关（默认开启，位于设置 → 常规），与「接管桌面空白处右键菜单【谨慎启用】」彻底解耦；3. 「快速一次性提醒（倒计时）」弹窗全面升级为与设置窗口一致的 Direct2D 主题风格（与到点提醒弹窗保持统一高颜值）。",
  "notes_en": "1. Eliminated desktop flash/blackout when downloading wallpapers or running NTP speed/sync in Settings by moving them to background worker threads and silently reusing registered NTP tasks when non-elevated; 2. Restored and decoupled the independent \"Double-click empty desktop to hide boxes & restore icons (again to show)\" toggle (enabled by default in Settings → General) from empty-desktop right-click takeover; 3. Upgraded the Quick Countdown Reminder creation window to match the Settings window's Direct2D theme style."
};
