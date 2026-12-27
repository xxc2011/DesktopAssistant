# Repository Agent Guidelines

## 局域网群晖 Gitea 自动备份规则（长期生效）

- 本仓库已配置局域网群晖 Gitea 远端 `gitea`（`http://192.168.88.10:8418/admin/DesktopOrganizer.git`）。
- 认证由本机 Windows Git Credential Manager（`credential.helper=manager`）托管，**严禁**将任何访问令牌明文写入仓库文件、提交历史或 `remote.gitea.url`。
- **每次完成本地修改提交（`git commit`）或打 tag（`git tag`）后**，必须自动执行以下命令同步推送到 Gitea：
  ```bash
  git push gitea <当前分支> --tags
  ```
- **以后不再推送到 `nas` SSH 裸仓库**。
- 如遇 Gitea 离线、端口不可达或凭据失效导致推送失败，**严禁静默忽略或伪报成功**，必须在回复中如实汇报失败原因和具体报错信息，方便后续处理与补推。
- 推送 `gitea` 仅用于局域网备份，**不会**自动触发向 `origin`（GitHub）、Cloudflare R2 或网站的公开发布；公开发布与升版本号仍须等待用户明确指令。
