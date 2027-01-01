# si

一个跑在终端里的极简 CLI agent：**工具有 bash、bing.com 搜索、文件读写、待办清单，支持后台任务**，模型经 OpenAI 兼容网关接入（默认指向本机 [magpie](https://github.com/) 网关）。

Rust 实现，核心逻辑在 `src/main.rs`，编译产物是单个可执行文件。

## 特性

- **真实环境执行**：命令跑在你的真实 `$SHELL` 里，继承完整环境变量；同一会话内 `cd` 等工作目录状态跨命令持续生效，不做任何沙箱隔离
- **后台任务**：长命令（编译/下载/训练）放后台运行，日志落在 `~/.local/share/si/tasks/`，随时查看进度、停止任务
- **模型列表 / 切换**：一键列出网关全部模型（上下文长度、reasoning 标记），切换并持久保存
- **Bing 搜索**：agent 工具 + 人类直连命令，RSS 优先、HTML 回退
- **流式输出 + spinner**：终端实时打字机效果，等待模型时行内旋转指示
- **Tab 补全**：补全 `/` 命令、`/think on|off`、`/model <已缓存模型>`、`/logs <任务 id>`
- **交互式模型选择**：`/model` 不带参数打开全屏选择列表，输入关键词实时过滤，↑↓ 选择、Enter 确认、Esc 取消
- **健壮性**：流式失败只在零增量时回退非流式；兼容增量/全量两种 tool_call 参数推送；超时杀整个进程组；上下文自动裁剪（工具结果只留头尾、超预算替换占位符）；会话自动保存
- **文件工具**：`read_file`（带行号、分页）、`write_file`（写前自动备份 `.si-bak`）、`edit_file`（精确唯一匹配替换）
- **待办清单（todo 工具）**：AI 执行多步骤任务时自动列出待办，实时显示每步状态（✓ 完成 / ▶ 进行中 / ○ 待办）和完成进度
- **底部固定菜单**：终端底部 5 行固定不滚动，一直显示当前模型/网关、实时 tok/s 与耗时、上下文占用进度条、待办清单；上方对话区正常滚动，历史进终端 scrollback 可回看
- **上下文自动压缩**：用量超过模型上下文上限 70% 时自动把最早若干轮摘要进 system 消息、只保留最近 3 轮，并裁剪早期工具输出
- **多语言**：界面支持中文 / English（`lang` 设置或 `SI_LANG` 环境变量），菜单、提示符、帮助、状态输出随语言切换
- **设置**：`/settings` 打开全屏设置界面，选中项按 Enter 打开选项列表交互选择（语言、开/关、max_tokens 预设、模型列表），也可自定义输入；或 `/settings <项> <值>` 直接修改并持久保存
- **自更新**：`si --update` 或 `/update` 检查 GitHub Release 新版本，自动对多个 GitHub 镜像测速并选最快下载替换自身
- **多平台**：Linux / macOS / Windows 预编译，GitHub Actions 自动构建发布，`install.sh` / `install.ps1` 一键安装
- **会话管理**：每段会话自动归档到 `~/.local/share/si/sessions/`，`/sessions` 打开全屏交互列表选择/切换/删除历史会话，`/new` 归档当前会话并开新会话
- **QQ 官方机器人**：`si --qq` 绑定自己的机器人应用（AppID/AppSecret 存本地，独立机器人账号，不用登录个人号），开机自启；私聊/群 @ 自动回复，回复末尾自动附工具调用轨迹
- **内置 gateway**：`si --serve` 起一个 HTTP 服务，提供 OpenAI 兼容 `/v1/chat/completions`，同时跑 QQ 官方机器人；另保留 OneBot v11 `/onebot` 上报入口

## 安装

一键安装（Linux / macOS，自动识别 x86_64 / aarch64，测速选择 GitHub 镜像）：

```bash
curl -fsSL https://raw.githubusercontent.com/ArchiveKey/si-agent/main/install.sh | sh
```

国内网络可用镜像（二选一）：

```bash
curl -fsSL https://gh-proxy.com/https://raw.githubusercontent.com/ArchiveKey/si-agent/main/install.sh | sh
curl -fsSL https://ghfast.top/https://raw.githubusercontent.com/ArchiveKey/si-agent/main/install.sh | sh
```

Windows（PowerShell）：

```powershell
irm https://raw.githubusercontent.com/ArchiveKey/si-agent/main/install.ps1 | iex
# 国内镜像：irm https://gh-proxy.com/https://raw.githubusercontent.com/ArchiveKey/si-agent/main/install.ps1 | iex
```

可选环境变量：`SI_INSTALL_DIR`（默认 `~/.local/bin`；Windows 默认 `%LOCALAPPDATA%\si`）、`SI_VERSION`（默认 `latest`）。
安装后 `si --update` 会按当前系统和架构自动匹配对应 Release 资产并更新。

支持的平台（Release 提供原始二进制和 `.tar.gz` 安装包）：

| 系统 | 架构 | 资产 |
|---|---|---|
| Linux | x86_64 | `si-linux-x86_64` |
| Linux | aarch64 | `si-linux-aarch64` |
| macOS | x86_64 | `si-macos-x86_64` |
| macOS | aarch64 | `si-macos-aarch64` |
| Windows | x86_64 | `si-windows-x86_64.exe` |

从源码构建：

```bash
git clone https://github.com/ArchiveKey/si-agent.git
cd si-agent
cargo build --release
sudo ln -sf "$PWD/target/release/si" /usr/local/bin/si
```

也可以 `cargo install --path .`。

## 使用

```bash
si                     # 交互模式（REPL）
si "查看内核版本"       # 单次执行
si -c                  # 恢复上次会话
si -m auto/glm-5.3-flash   # 指定模型
si --models            # 列出网关可用模型
si --jobs              # 后台任务列表
si --logs <id>         # 查看后台任务日志
si --kill <id>         # 停止后台任务
si --update            # 检查新版本并自动更新（镜像测速选最快）
si --serve             # 启动内置 gateway（OpenAI 兼容 + QQ 官方机器人，默认 127.0.0.1:8787）
si --qq                # 绑定自己的 QQ 官方机器人（AppID/AppSecret）并设为开机自启
si --serve 0.0.0.0     # 监听所有网卡（局域网 / 公网可访问）
si --version           # 显示版本
```

### 内置 gateway 接入 QQ

`si --serve` 起一个 HTTP 服务，同时提供两个入口：

| 端点 | 用途 |
|---|---|
| `GET /health` | 健康检查，返回当前模型与版本 |
| `GET /v1/models` | 转发到上游网关的模型列表 |
| `POST /v1/chat/completions` | OpenAI 兼容，按 `user` 字段隔离会话；返回内容末尾附工具调用轨迹 |
| `POST /onebot` | OneBot v11 事件上报入口，立即回 204，后台线程跑 agent 再回发 QQ |

配置（`/settings` 或 `config.json`）：

- `gateway_port`：监听端口，默认 `8787`
- `qq_app_id` / `qq_app_secret`：QQ 官方机器人的 AppID 与 AppSecret（`si --qq` 写入）
- `onebot_api` / `onebot_token`：可选，兼容任何 OneBot v11 实现的 HTTP API

### 接入 QQ（官方机器人，扫个码就行）

```bash
si --qq
```

直接扫终端里给出的二维码（`~/.config/si/qq-connect.png`，或直接用手机 QQ 打开打印出来的链接）：腾讯会**自动创建并绑定一个机器人**（独立机器人账号，头像带「机器人」标识，不用你的大号），AppSecret 用本机生成的 AES-256 密钥加密回传，只有本地能解。

整套流程对齐 Hermes 的 `qqbot` 插件：`/lite/create_bind_task` 建任务 → 轮询 `/lite/poll_bind_result` → AES-256-GCM 解密 AppSecret（二维码过期自动刷新，最多 3 次）。

拿到凭据后它会：

1. 真实校验：`getAppAccessToken` → `/gateway` → WebSocket Identify → 等 `READY`，打印机器人名称与 id；
2. 写入 `~/.config/si/config.json`（只存自己的凭据，不读其他工具的配置）；
3. 生成 `~/.config/systemd/user/si-gateway.service`，`enable + restart`，实现**开机自启**。

扫码不成（或已有 AppID/AppSecret）时会退到手动输入。之后在 QQ 里私聊这个机器人，或在群里 @它，就会自动回复，回复末尾带 `🔧 工具调用` 轨迹。

管理自启：

```bash
si --service install     # 写 unit + enable + restart
si --service status      # 查看 active / enabled / 已绑定机器人
si --service uninstall   # 停用并删除 unit
```

协议细节：QQ 开放平台 API v2（`https://api.sgroup.qq.com`），intents = C2C(1<<25) | 群 @(1<<30) | 频道私信(1<<12) | 频道消息(1<<26)，带心跳与断线重连；本地自建测试网关可用 `SI_QQ_API_BASE` / `SI_QQ_TOKEN_URL` 覆盖。

### REPL 内命令

| 命令 | 说明 |
|---|---|
| `/models [关键词]` | 列出可用模型 |
| `/model [id]` | 切换模型（持久保存）；不带参数打开带搜索的交互式选择列表 |
| `/settings [项 值]` | 查看/修改设置（`lang`、`show_thinking`、`model`、`max_tokens`、`base_url`、`api_key`、`gateway_port`、`qq_app_id`、`qq_app_secret`、`onebot_api`、`onebot_token`）；不带参数打开交互式设置界面，Enter 打开选项列表进行选择 |
| `/update` | 检查并自动更新到最新 Release（GitHub 镜像测速选最快） |
| `/search <关键词>` | 直接 Bing 搜索（不走模型） |
| `/think [on\|off]` | 查看上一轮思考过程全文 / 开关实时显示（Cline 式：流式显示，显示完自动收起为一行摘要） |
| `/jobs` `/logs <id> [n]` `/kill <id>` | 管理后台任务 |
| `/clear` `/resume` `/exit` | 会话管理 |
| `/sessions` | 交互式会话管理：↑↓ 选择/切换已保存会话，Enter 打开，`d` 删除归档 |
| `/new` | 归档当前会话并开始新会话（旧会话可在 `/sessions` 中找回） |

## 配置

配置文件 `~/.config/si/config.json`（环境变量 `SI_BASE_URL` / `SI_MODEL` / `SI_API_KEY` / `SI_LANG` 优先）：

```json
{
  "base_url": "http://127.0.0.1:3425/v1",
  "model": "group/deepseek-flash-rotate",
  "api_key": "",
  "max_tokens": 8192,
  "show_thinking": true,
  "lang": "zh"
}
```

任何 OpenAI 兼容网关（vLLM、Ollama 的 OpenAI 端点、OneAPI、magpie 等）都可以接入，只需改 `base_url` 和 `model`。

## 数据目录

| 路径 | 内容 |
|---|---|
| `~/.config/si/config.json` | 配置 |
| `~/.local/share/si/tasks/` | 后台任务日志与注册表 |
| `~/.local/share/si/sessions/` | 会话存档（`current.json` 为可恢复会话） |

## License

MIT
