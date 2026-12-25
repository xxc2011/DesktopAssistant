window.__DA_VERSION__ = {
  "version": "2.4.24",
  "url": "https://dl.xxc666.com/DesktopAssistant.exe",
  "download_url": "https://dl.xxc666.com/DesktopAssistant.exe?v=2.4.24",
  "notes_zh": "1. 优化系统右键菜单复制/剪切剪贴板机制：保留 Windows Shell 原生活体 IDataObject（避免提前 OleFlushClipboard 拍平与 OpenClipboard 锁竞争清空 Shell IDList Array），改用无锁 OleGetClipboard 校验，并在程序退出时持久化，全面兼容资源管理器、ABC File Manager、Directory Opus 等多类文件管理器跨程序剪切移动；2. 完整包含 v2.4.23 新增的「图片预览」真缩略图视图（「图片」页签自动切换）与跨盘符剪贴修复。",
  "notes_en": "1. Upgraded Shell clipboard preservation for Cut/Copy: preserves Windows Explorer's live IDataObject instead of prematurely calling OleFlushClipboard, verifies Preferred DropEffect lock-free via OleGetClipboard with an OleSetClipboard fallback, and flushes cleanly only on app exit for full compatibility with Explorer, ABC File Manager, Directory Opus, etc.; 2. Includes v2.4.23's Image Preview thumbnail mode and cross-drive clipboard fixes."
};
