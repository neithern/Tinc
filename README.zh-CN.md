<p align="center">
  <img src="./crates/tinc-app/assets/icon.svg" alt="Tinc" width="128" />
</p>

<h1 align="center">Tinc</h1>

<p align="center">
  面向 AI Coding Agent 与现代命令行工作流的轻量级独立 macOS &amp; Linux 终端。
</p>

<p align="center">
  <a href="./README.md">English</a> | 简体中文
</p>

<p align="center">
  <a href="https://github.com/neithern/Tinc/releases"><img alt="Releases" src="https://img.shields.io/github/v/release/neithern/Tinc?label=Release&color=black" /></a>
  <a href="./LICENSE"><img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue" /></a>
  <a href="https://github.com/DEEIX-AI/Winc"><img alt="Based on Winc" src="https://img.shields.io/badge/Based%20on-Winc-2f855a" /></a>
  <a href="https://github.com/DEEIX-AI/cpui"><img alt="Built with CPUI" src="https://img.shields.io/badge/Built%20with-CPUI-6e40c9" /></a>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-b7410e" />
  <img alt="Platforms" src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Linux-555" />
</p>

---

## 概述

**Tinc** 是一款面向 **macOS & Linux** 的轻量级独立终端，基于 [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) 的终端与渲染引擎构建，围绕 **AI Coding Agent** 与现代命令行协作工作流打磨。

> **关于名字**：**Tinc** 读音同 *tink*，摹拟金属轻碰时清脆、短促的「叮当」声——寄托了应用**清脆、干脆、轻快**的产品定位。

Tinc 的终端与渲染实现基于 [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc)，相关上游源码已内化到本仓 `crates/winc-*` 及 `crates/tinc-app/src/` 等目录，并针对独立终端场景进行了裁剪与修改（不包含 Winc 的编辑器、LSP、Markdown 与插件模块）。上游同步基线与路径映射见 [`upstream/winc.toml`](./upstream/winc.toml)，维护流程见 [AGENTS.md](./AGENTS.md)。

---

## 核心特性

### AI Agent 协作
- **行内快捷指令（`?`）**：空提示符按 `?`（或自定义快捷键）原位呼出输入条，向 9 种内置 Agent（Claude Code、Codex、Antigravity、OpenCode、Copilot、Qoder、Pi / Pig、Grok Build、Kimi）及自定义 CLI Agent 发送单次指令；支持 `Tab` 切换目标、同窗格续接对话以及自动附带上一条失败命令上下文。
- **自动发现与自定义 Agent**：默认按 **OSC 7501** 自动识别未配置的 CLI Agent（可在设置中切换为「关闭 / OSC 7501」），在后台静默探测其参数能力并弹出 Toast 一键添加；自定义 Agent 与内置 Agent 一样在标签页与侧边栏显示彩色字母徽标。
- **Agent 状态边栏（`⇧⌘A`）**：单行紧凑监控本地、SSH、Docker 与 Herdr 窗格中的 Agent 状态（Logo + 标题 + 统一 7px 状态圆点 + 底部进度条，空闲 Agent 不误亮忙碌圆点），支持一键批准、**窗格写入锁定（`⇧⌘L`）**与**一键发送给 Agent（`⇧⌘E`）**。
- **内置 MCP 与 CLI**：内置 `tinc mcp`（9 个终端控制工具）、`tinc` 自动化 CLI 与 `tinc skill` 一键配置。

### 现代终端与会话保活
- **命令块与高效导航**：长输出命令吸顶、命令块折叠与一键复制、单窗格（`⌘F`）与全局（`⇧⌘F`）查找、`⌘/Ctrl+点击` 跳行/目录、键盘 Hint 模式（`⇧⌘U`）。
- **统一多模式命令面板（`⇧⌘P` / `Ctrl+Shift+P`）**：支持中文拼音模糊搜索，一站式切换命令（`>`）、标签页（`@`）、快速连接 Agent / SSH / Docker / Herdr / 本地 Shell（`~`）、全局查找（`/`）、命令块（`:`）与目录快跳。
- **本地后台保活**：内置守护进程，提供「关闭」、「仅活跃」（默认：未退出的运行任务、Agent 会话（含空闲）及远端/容器/Root 会话关窗或重启均自动保留）与「全部」三种策略，并在标签 Tooltip 与分屏浮窗右下角标注「保活」。
- **SSH 远端增强**：自动探测远端工具与 Agent、远端文件按需预览（`⌘/Ctrl+点击`，≤10 MiB）、截图/文件粘贴自动上传，以及行内 `?` 输出的本地进程内流式 Markdown 渲染（OSC 7502）。
- **外部环境与 Root 标识**：处于 SSH、Docker、Herdr、Podman、kubectl 等外部会话时，标签背景自动按环境名稳定哈希染色并绘 1px 同色圆角细边框；本机 `sudo` / `su` 提权会话自动以危险色标红「Root」，停在提示符时不误亮忙碌圆点，退出回到本地 Shell 后自动恢复默认样式。
- **无头保活服务与浏览器远程网关（`tinc serve` / `tinc-web`）**：可选独立单二进制无头服务与 Web 网关（`crates/tinc-web`，默认端口 `7501`），内嵌轻量 Preact + `xterm.js` 前端。支持 **Headless 保活模式（`tinc serve` / `--mode daemon`）**：基于 `tinc-pty --daemon` v6 多客户端并发订阅（与桌面 `tinc-gui` 共享同源原生增量流且桌面窗口尺寸优先），内置 `$TINC_SOCKET` IPC 服务端（完整支持无显示器环境下的 `tinc` CLI、`tinc mcp` 9 大工具与 `tinc watch`，遵循桌面优先/无头兜底指针策略，并支持 `--no-web` 纯无头运行），同时提供 8 套桌面同源主题、左右分屏、OSC 133 命令块与写入锁；亦保留 **桌面伴生模式（`tinc web --mode bridge`）** 桥接 `$TINC_SOCKET`。内置回环免密门禁、Argon2id 密码、Cookie + CSRF、`Origin`/`Sec-Fetch-Site` 防护、一次性 WS 票据及 `--base-path` 反代前缀，详见 [`crates/tinc-web/README.md`](./crates/tinc-web/README.md)。

### 原生 macOS 与 Linux 体验
- **高刷清晰渲染**：原生宽字符与 Emoji、矢量制表符与 Powerline 精准衔接、4 套深色 + 4 套浅色内置主题（支持自定义 JSON 主题）与窗口透明度调节。
- **系统深度集成**：macOS 原生毛玻璃、下拉终端（Quick Terminal）与 Quick Look 速览；Linux Wayland & X11 自绘顶栏与 GTK/GNOME 主题/布局同步；应用内自动更新与中/英双语实时切换。

---

## 配合 Docker 与 Herdr-Core（`hc`）使用

Tinc 以**零配置、零冷启动开销**的方式集成 **Docker 容器**与 **[Herdr-Core](https://herdr.dev/core/)（`hc`）**：仅在打开顶栏「**连接到…**」菜单或命令面板 **`~`** 模式时，才会在后台按需探测可用目标。

### Docker 容器
开箱兼容 Docker Desktop、OrbStack、Rancher Desktop 与 Linux Docker Engine：

1. 正常启动本地 Docker 容器。
2. 点击顶栏「**连接到… → Docker**」，或按 `⇧⌘P` / `Ctrl+Shift+P` 输入 `~` 模糊搜索运行中的容器。
3. 选中容器即可在新标签中直接进入交互式登录 Shell（优先 `zsh`，自动回退 `bash` / `sh`）。

- Docker 标签会自动获得柔和背景染色，悬停 Tooltip 显示 **`Docker`**。
- 容器内运行的 AI Agent 同样会被左侧 Agent 边栏识别与追踪。

### Herdr-Core（`hc`）
[Herdr-Core](https://herdr.dev/core/)（命令行工具 `hc`）是一款开源无界面终端运行时，可将终端进程与 AI Coding Agent 持久化托管在后台及远端机器上。与 Tinc 搭配使用时，可在 Tinc 原生界面中无缝获得跨端持久化终端与多机编排能力。

**1. 安装 `herdr-core`（官方脚本）：**
```bash
curl -fsSL https://releases.herdr.dev/core/install.sh | sh
```
如需管理远端机器，可通过 `hc` 添加 SSH 目标：
```bash
hc machine add user@host
```

**2. 在 Tinc 中直接使用：**
安装 `hc` 后，顶栏「**连接到… → Herdr**」与命令面板 **`~`** 会自动展示：
- **新建 Herdr 终端**：在本地新建受 `hc` 托管的终端并立即附加进入。
- **运行中终端**：列出当前存活的 `hc` 终端（`hc ls`），选中即可带回卷历史附加（按 `Ctrl+\` 可随时断开，后台进程继续运行）。
- **远程机器**：列出已配置的 `hc` 机器（`hc machine ls`），选中即可直接在该机器上新建并附加终端。

> **提示**：附加到 `hc` 的标签会自动获得柔和背景染色并在 Tooltip 中标注 **`Herdr`**，其中运行的 AI Agent 也会自动接入左侧 Agent 状态边栏。

---

## CLI 与协议速查

### `tinc` CLI 命令
| 命令 | 说明 |
| :--- | :--- |
| `tinc ls [--json]` | 列出所有窗口、标签与窗格状态 |
| `tinc new [--env K=V] [--tag T]` | 新建标签（可选环境变量与语义标签） |
| `tinc split [--tag T]` | 水平/垂直拆分窗格 |
| `tinc send [--paste] [--tags t1,t2]` | 向指定窗格发送输入（自动遵守写入锁定） |
| `tinc wait [--tags t1,t2]` | 等待窗格命令完成或状态变化 |
| `tinc watch [--pane <id> \| --tag <t>]` | 长连接持续订阅终端与 Agent 语义事件流（NDJSON） |
| `tinc capture [--last-command] [--ansi]` | 抓取最近输出或上一条命令块 |
| `tinc preview [--close] <file...>` | macOS 进程内 Quick Look 速览（支持 `-` 标准输入） |
| `tinc mcp [--print-config]` | 启动内置 stdio MCP Server 或打印客户端配置 |
| `tinc skill` | 安装或导出 Agent Skill |
| `tinc serve [--no-web] [--ipc-socket <p>] [--listen <addr>]` | 启动无头保活服务（`daemon` 模式 + `$TINC_SOCKET` IPC，可选纯无头或同时开启 Web UI） |
| `tinc web [--mode bridge\|daemon] [--listen <addr>] \| passwd` | 启动浏览器远程网关（默认 `127.0.0.1:7501`），或设置访问密码 |
| `tinc focus` / `close` / `clear` / `zoom` / `rename` / `tag` / `status` | 窗格焦点、生命周期、布局与标签状态控制 |

### 语义终端协议
| 协议 | 用途 |
| :--- | :--- |
| **OSC 133** | 命令块边界、工作目录、退出码、耗时与折叠 |
| **OSC 7501** | Agent 运行/审批/完成状态、进度条与系统通知 |
| **OSC 1337 / Kitty** | 终端内联图片渲染（PNG / JPEG / GIF / WebP / BMP / HEIC） |
| **OSC 10/11/12/4 · Mode 2031 · `COLORFGBG`** | 终端配色查询、深浅色主题实时推送（`CSI ? 996/997 n`）与启动环境变量 |

---

## 本地构建与开发

> 仓库目录结构、上游 Winc 追踪机制与内部架构说明请参阅 [AGENTS.md](./AGENTS.md)。

### 克隆与测试

> `tinc` 为轻量 CLI（`crates/tinc-cli`）；桌面图形界面为 `tinc-gui`（`crates/tinc-gui`），所有 GUI 依赖仅由 `tinc-gui` 链接。

```bash
git clone https://github.com/neithern/Tinc.git
cd Tinc

cargo xtask check-links
cargo build -p tinc-cli -p tinc-gui -p tinc-pty
cargo test -p tinc-stub-preview -p tinc-support -p tinc-ipc -p tinc-cli -p tinc-md -p tinc-pty -p tinc-app -p xtask
```

### 打包与安装
- **macOS**：`cargo xtask tinc-app`（`.app`） / `cargo xtask tinc-dmg`（`.dmg`）
- **Linux**：`cargo xtask linux-install`（安装到 `~/.local`，加 `--system` 安装到 `/usr/local`） / `cargo xtask linux-uninstall`；[GitHub Releases](https://github.com/neithern/Tinc/releases) 亦提供 `x86_64` 与 `aarch64` 的 `.tar.gz`、`.rpm` 与 `.deb` 预构建包
- **Headless 远端工具包**：`cargo xtask remote-pack`（打包零 GUI 的 `tinc-pty`，用于远端服务器；加 `--with-web` 可一并构建前端并以 `--profile gateway` 打入 `tinc-web`）

---

## 许可证

本项目基于 [GPL-3.0-or-later](LICENSE) 协议开源。
