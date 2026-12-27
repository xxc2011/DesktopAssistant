# Repository Agent Guidelines

## 局域网 NAS Git 自动备份规则（长期生效）

- 本仓库已配置局域网群晖 NAS 备份远端 `nas`（`nas-git:/volume1/git/desktop-assistant.git`，对应主机 `192.168.88.10`，使用 `~/.ssh/nas_git_key` 与 `C:/PROGRA~1/Git/usr/bin/ssh.exe`、`/usr/local/bin/git-receive-pack`、`/usr/local/bin/git-upload-pack`）。
- **每次完成本地修改提交（`git commit`）或打 tag（`git tag`）后**，必须自动执行以下命令同步备份到 NAS：
  ```bash
  git push nas <当前分支> --tags
  ```
- 如遇 NAS 离线、SSH 连接失败或推送报错，**严禁静默跳过或伪报成功**，必须在回复中如实告知失败原因和具体报错信息，方便后续补推。
- 推送 `nas` 仅用于局域网备份，**不会**替代或自动触发向 `origin`（GitHub）、Cloudflare R2 或网站的公开发布；公开发布与升版本号仍须等待用户明确指令。
