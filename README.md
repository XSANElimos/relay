# Relay

让一个管理模型长期跟进你的工作。你直接说、随时看，发现不对就纠正。换会话、模型或 Harness 后，接手者应能找回决定和依据，无需你找旧聊天或重讲一遍。

## 下一轮从这里开始

**用户已明确，核心先看拿掉原聊天后工作能否继续，界面单独验收。** 下一步验证全新聊天能否自然沿用上一会话形成的纠正和工作方式。先读 [下一步与验证记录](NEXT.md)，再按需查 [产品决定](RELAY-REQUIREMENTS.md)。[跨会话纠错演练](handoff.md) 是虚构对照，不是实测结果。

用户定目标、权限和最终取舍。[管理模型](models.md) 自己判断怎样执行、何时复核、要留下或修正哪些资料。文档是否有用，看下一位能否找到依据、做对下一步，纠正后不再沿用旧结论。维护本项目也遵循 [这项约定](AGENTS.md)。

Relay 提供可核实的运行事实、用户交互、权限边界、恢复和唤醒。首个管理模型运行在 Pi 中。先复用 Pi 的模型调用、Agent 循环、工具、上下文和会话，缺什么再考虑小扩展。改 Pi 本体前先留下实测缺口。

当前源码的桌面入口为 Rust + iced 的 relay，relay-cli 为共用 Manager 的 JSONL 入口。管理模型可以读写工作区中的 Relay 资料，调整工作台和安排；工作原则为根 [models.md](models.md) 中已接入的 v6 极简长期私人助理提示。资料读写、版本冲突保护和 fresh 隔离已有核心回归，真实模型是否选择保存、能否稳定把偏好延续到全新聊天仍见 [当前证据](NEXT.md#当前证据)。源码工具包括 `relay_suggest`、`relay_wake` 与 `relay_present`，呈现约定见 [管理模型呈现接口](UI-PRESENTATION.md)。

界面工作另见 [UI 交接](UI-HANDOFF.md) 和 [V4 离线原型](ui-reference/relay-v4.html)。

## 第一版怎样判断有用

让用户连续一周自然地穿插处理几条工作，期间换模型、关掉界面、隔天改口。观察用户有几次被迫找旧会话、重复交代背景、手动整理文档，或纠正串到其他任务里的指令。特别检查有没有漏掉已暂停的操作、把旧结论当成新事实，或把未经验证的结果说成完成。

## Windows 运行与撤销

Pi 独立安装在项目外。新环境先装 Node.js 24，再安装这里验证过的 Pi 版本。

```powershell
npm install -g --ignore-scripts @earendil-works/pi-coding-agent@1.10.0
```

运行 `pi`，用 `/login` 或 Pi 的方式配置模型和凭据。Relay 不接收或保存模型密钥，默认沿用 Pi 的模型，可用 `RELAY_MODEL=provider/model` 指定。调用可能向提供方发送上下文并计费，已有配置不代表获准外发项目资料。

**当前源码入口。**

```powershell
cargo test --locked
cargo build --release --locked --bin relay --bin relay-cli
cargo build --release --locked --example preview
python -X utf8 -I -B tests/iced_smoke.py target/release/examples/preview.exe --theme dark
python -X utf8 -I -B tests/iced_smoke.py target/release/examples/preview.exe --theme light --scale 1.5
python -X utf8 -I -B tests/cli_smoke.py target\release\relay-cli.exe
```

`relay` 与 `relay-cli` 是源码入口。`--example preview`、`iced_smoke.py` 和 `cli_smoke.py` 只用于隔离预览与本地回环合成响应验证，不等同于真实模型或实际安装环境的端到端结果。2026-12-20 的构建哈希、检查结果和真实模型证据边界见 [当前证据](NEXT.md#当前证据)。

运行 `pwsh -NoProfile -File scripts/deploy.ps1` 可把 release 的 `relay.exe` 与 `relay-cli.exe` 暂存后部署到 `%LOCALAPPDATA%\Relay\app`。首次启动进入工作区向导；部署、数据位置、工作区切换和回滚见 [便携部署](DEPLOYMENT.md)。启动、工作原则、扩展、工作区和会话恢复不依赖源码或开发目录，仍需 Node、Pi 和模型配置。

- `RELAY_HOME` 为 Relay 数据根目录，须为绝对路径，未设置时默认为 `%LOCALAPPDATA%\Relay\Pi`。其中 `sessions` 是固定单会话 `relay-manager` 的会话目录，内嵌扩展和锁文件也在此目录下。用户工作区由 `%LOCALAPPDATA%\Relay\settings.json` 的 `workspace_path` 指定，不再固定在 `RELAY_HOME` 下。
- `RELAY_PI` 可指定 Pi 的绝对 `.exe` 或 `.js` 入口。未设置时使用 `%APPDATA%\npm\node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js`，由 `%ProgramFiles%\nodejs\node.exe` 启动。
- Pi 的登录、模型和其它代理配置仍由 Pi 自己的代理目录管理，默认 `~/.pi/agent`，可用 `PI_CODING_AGENT_DIR` 覆盖。Relay 启动 Pi 时沿用该环境，与 `RELAY_HOME` 分开。

**停用或卸载**

关闭 Relay 并删除复制出去的程序即可停用，数据保留。清理前确认历史是否要留，按需备份 `sessions` 和 `workspace`，只处理确认过的 Relay 数据目录。保留共享的 Pi 安装与配置、DSH 和旧 Board、模型池、成绩、交接单、收件箱等原始资料，不将旧原型数据导入 Pi。
