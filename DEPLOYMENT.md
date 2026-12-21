# Relay 便携部署

在仓库根目录运行：

```powershell
pwsh -NoProfile -File scripts/deploy.ps1
```

默认构建 release 的 `relay.exe` 与 `relay-cli.exe`，再部署到 `%LOCALAPPDATA%\Relay\app`。可用 `-InstallRoot <绝对目录>` 指定其他安装目录，或用 `-SkipBuild` 复用 `target\release` 中已有产物。部署先在安装目录父级创建同卷 `.app-staging-*`，复制完成后再替换旧程序。若目标程序正在运行，脚本会报出进程并停止，不会结束进程。已有目录只有在为空或包含 `relay.exe`、`relay-cli.exe` 时才允许更新，Relay 用户数据路径会被拒绝。

默认安装时上一版本保留为 `%LOCALAPPDATA%\Relay\.app-previous-*`。使用自定义 `-InstallRoot` 时，上一版本保留在该安装目录的父目录下，名称为 `.app-previous-*`。更新采用 staging 与目录 rename，并在当前进程内捕获失败后恢复上一版本。断电或进程被强杀时不保证原子回滚，因此不要将这一流程描述为断电级原子替换。

## 首次启动

首次启动进入工作区向导。默认建议用户文档目录下的 `Relay` 文件夹，也可填写其他已存在的绝对目录，或点击“创建目录”。设置保存在 `%LOCALAPPDATA%\Relay\settings.json`，只包含版本、完成标记和绝对工作区路径。若设置缺失、格式无效、未完成或目录失效，启动会重新进入向导。

完成后启动 Manager。Pi 登录与模型配置仍由 Pi 管理，Relay 不保存 Pi 密钥。Node 或 Pi 缺失、模型未配置、锁冲突和连接错误会保留现有分类显示。

## 数据位置与切换工作区

- 程序：默认 `%LOCALAPPDATA%\Relay\app`。
- 设置：`%LOCALAPPDATA%\Relay\settings.json`。
- Pi 会话、扩展和锁：`RELAY_HOME`，未设置时为 `%LOCALAPPDATA%\Relay\Pi`。
- 用户工作资料：向导中选择的绝对工作区目录。
- Pi 登录和模型配置：仍由 Pi 自己的代理目录管理。

当前版本只在首次设置或设置失效时进入向导，不提供应用内切换入口。需要切换时，关闭 Relay，删除或移走 `%LOCALAPPDATA%\Relay\settings.json`，再启动并按向导选择另一个已存在、可读写的绝对目录。该操作只重置 Relay 设置，不删除 `Pi`、会话或用户工作资料。

## 回滚

先关闭 Relay。默认安装时在 `%LOCALAPPDATA%\Relay` 下找到 `.app-previous-*`，自定义安装时在该安装目录的父目录下查找。将当前安装目录移开，再把上一版本目录改名为当前安装目录名。不要删除 `Pi`、`settings.json` 或用户工作区来执行回滚。
