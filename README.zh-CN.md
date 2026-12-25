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

Tinc 基于 [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) 的终端与渲染底座（`winc-pty`、`winc-config`、`winc-theme`、`winc-i18n`、`cpui-render`）构建，剥离编辑器、LSP、Markdown 解析与插件等重型模块，专注于多终端协作、Agent 状态感知、自动化控制与原生桌面体验。

> **关于名字**：**Tinc** 读音同 *tink*，摹拟金属轻碰时清脆、短促的「叮当」声——寄托了应用**清脆、干脆、轻快**的产品定位。

---

## 核心特性

### 1. AI Agent 协作闭环
- **行内 Agent 快捷指令**：空提示符输入 `?` 原位呼出输入条（支持连按 `??` 透传、Vi 模式 `Esc → ?` 自动避让，也可在快捷键设置中自定义呼出键如 `⌘/`），向 10 种内置核心 Agent（Claude Code、Codex、Antigravity、OpenCode、Copilot、DeepSeek、Qoder、Pi / Pig、Grok Build、Kimi）及自定义 CLI Agent 发送单次指令；支持 `Tab` 切换目标 Agent、`↑`/`↓` 历史翻阅、同窗格自动续接对话（`↩ / +` 一键切换）以及自动附带上一条失败命令块上下文。
- **Agent 状态边栏（`⇧⌘A`）**：可停靠、可缩放的左侧边栏，实时识别内置核心 Agent 与用户自定义 Agent 的运行、等待审批与完成状态，支持一键批准；对 SSH / 容器 / `herdr-core` 远程窗格同时提供标题与屏幕特征兜底识别。
- **窗格写入保护与联动**：支持 **写入锁定（`⇧⌘L`）**（拦截外部脚本/Agent 写入，保留人工输入）与 **一键发送给 Agent（`⇧⌘E`）**（发送选区或命令块并高亮外部写入）。
- **独立 Agent 设置页、自定义 Agent 与自动发现**：集中配置总开关、默认 Agent、窗格续接、权限模式（默认安全 / 允许修改工作区 / 全部允许）、附加 CLI 参数、实时命令预览与已添加的自定义 Agent 列表。当本机终端运行未配置的新交互式 CLI Agent 时，Tinc 会在后台静默执行 `--help` 语义自省（自动识别 `-p` / `--continue`），验证通过后弹出 Toast 一键添加。

### 2. 内置 MCP Server、自动化 CLI 与独立 `acp-tty`
GUI 启动时自动创建仅当前用户可读写的本地 Unix Domain Socket，并向终端注入 `TERM_PROGRAM=tinc`、`TINC_SOCKET`、`TINC_WINDOW`、`TINC_PANE`：
- **零依赖 MCP Server**：通过 `tinc mcp` 提供标准 stdio JSON-RPC 2.0 服务（暴露 9 个终端控制工具，可用 `tinc mcp --print-config` 导出配置）。
- **独立零 GUI 通用 ACP 桥接与流式 Markdown 渲染器（`acp-tty`）**：随 `Tinc.app/Contents/MacOS/acp-tty` 分发，不链接任何 GUI 框架，也可独立运行于任意终端或 Linux 远端机：
  - **统一 `--cmd` 桥接**：通过 `acp-tty --app <name> --cmd <program> [args...]` 直接桥接 stdio ACP 服务（如内置 DeepSeek），自动补全 GUI `PATH` 并在 ACP `session/new` 注入 `tinc mcp`（`--no-tinc-mcp` 可关闭）。
  - **极简 TUI 与 Tinc 联动**：内置 `/new`、`/model`、`/thinking`、`/skills`、`/approve`、`/clear`、`/help`、`/quit` 斜杠命令与内联选择器，原生输出状态/审批与可折叠工具块。
  - **本地与远程流式 Markdown 渲染**：`acp-tty md-render` 零拷贝复用上游 `winc-preview::markdown`，自动识别 Markdown 并流式输出对齐框线表格、任务清单、GFM 提示块、CJK 强调与可点击链接；本地行内 `?` 与远程 SSH 行内 `?`（开启「设置 → 集成 → 远程 Markdown 渲染」）均通过本地 `acp-tty` 渲染，`tinc-app` 主程序零 Markdown 解析依赖。
- **多 Agent Hooks & Skill 安装**：内置 `tinc hooks`（一键配置本地通知桥接，支持 `tmux` 透传与 `tinc hooks --print-remote | ssh <host> sh` 远端零依赖部署）与 `tinc skill`（覆盖 10 种内置核心 Agent）。

### 3. 现代终端体验与会话保活
- **命令块交互**：支持长输出 **命令吸顶（Sticky Header）**、单条命令输出 **折叠/展开与一键复制**、左侧状态色带与退出码/耗时标注。
- **统一多模式命令面板（`⇧⌘P` / `Ctrl+Shift+P`）**：支持中文拼音首字母/全拼模糊搜索与全角前缀自动归一化，一站式切换命令（`>`）、标签页（`@`）、连接已安装 Agent / SSH 主机 / 本地 Shell（`~`，带真实 Agent 图标）、跨窗格全局查找（`/`）、命令块跳转（`:`）与目录快跳（无前缀）。
- **高效导航与搜索**：单窗格查找条（`⌘F`，支持 `Aa` / `ab` / `.*` 与滚动条刻度）、跨标签/跨窗格全局查找面板（`⇧⌘F`）、跨行折行 URL 与 `path:line:col` / 本地目录 `⌘/Ctrl+点击` 直达，以及 `⇧⌘U` 键盘 Hint 模式。
- **内联图片与剪贴板协同**：支持 Kitty 图形协议与 iTerm2 内联图片（macOS 由 `shims/winc-preview` 直连系统 **ImageIO / CoreGraphics** 解码缩放，Linux 支持 `gdk-pixbuf` 解码回退）；本地粘贴截图/文件（支持 macOS 从 VS Code 资源管理器复制的文件与 Linux Wayland 剪贴板/拖放）自动落盘插路径，SSH / `herdr-core` 窗格自动复用 OpenSSH `ControlMaster` 后台分块上传。
- **岛屿式分屏与标签栏**：岛屿卡片分屏（单标签上限 25 窗格，同向拆分自动均分并按窗口尺寸自适应最小宽高）、右上角悬停浮动工具栏、自适应分段胶囊标签栏与 **跨窗口移动标签页**，统一标题优先级并清晰区分本地、保活与 Herdr 远程会话。
- **本地保活与 Herdr 跨端后端**（同窗混排、正交配置）：
  - **本地会话保活**（独立零 GUI `tinc-pty --daemon`）：提供 `关闭`（直连管道 + 崩溃输出录制回放）/ `仅活跃`（默认，仅保活运行中命令或 Agent）/ `全部`（无损保活全部本地终端与画面状态）三档策略，基于内核 `flock` 存活锁与 v4 单帧退出移交 / 启动孤儿对账机制，支持跨版本共存与零残留清理。
  - **远端 Tinc 协作（SSH 原生增强）**：复用 OpenSSH `ControlMaster` 旁路静默探测远端 `tinc` / `tinc-pty` / `acp-tty` 与已安装 Agent（标签 Tooltip 轻提示 + SSH 行内 `?` 优先匹配远端 Agent），自动声明 `COLORTERM=truecolor`；支持 `⌘/Ctrl+点击` 远端文件路径流式拉取（≤10 MiB）并调起本地 Quick Look / 系统预览；内置权限隔离的反向 `$TINC_SOCKET` 代理（「设置 → 集成 → 远端协作权限」三档策略：`关闭` / `只读与通知`（默认） / `完全`，支持命令面板按主机一键信任并实时生效）；支持通过 SSH 正向转发远端 `tinc-pty --daemon` 建立原生可重连保活标签。
  - **跨端与远程**（`herdr-core` / `hc`）：支持远程机器托管、外部终端附加与跨端协同。

### 4. 原生 macOS 与 Linux 桌面体验
- **CPUI 高刷渲染**：原生支持宽字符与 Emoji 组合序列、像素对齐 Unicode 制表符与 Powerline 矢量符号精准衔接、最低对比度保护、精选 4 套深色 + 4 套浅色内置主题（完整兼容自定义主题）、硬件 `DisplayLink` 帧合并与光标闪烁局部增量重绘（`damage_next_frame`）。
- **macOS 原生交互**：毛玻璃窗口背景与可调不透明度、全屏与按窗口红绿灯适配、原生菜单栏与带副标题右键菜单、全局下拉终端（Quick Terminal，支持多方位停靠与独立会话持久化）、进程内 Quick Look 预览、辅助功能（Accessibility）选区暴露。
- **Linux 原生桌面（Wayland & X11）**：自绘顶栏与真圆角裁剪、`wl_subsurface` 客户端外阴影、跟随 GTK/GNOME 窗口按钮排布/系统主题/字体变化（`xdg-desktop-portal` + `gsettings`）、统一背景透明与不透明度控制、X11 XIM 输入法、D-Bus 单实例与 `xdg-activation-v1` 激活、自绘弹出菜单与外部编辑器直达。
- **跨平台体验打磨**：自动隐藏且悬停/按住平滑加粗可拖动滚动条、统一卡片进出场动效与悬停保活 Toast、macOS / Linux 应用内带进度条自动更新与多版本合并更新日志、中/英双语实时切换与多窗口防抖持久化。

---

## CLI 与协议速查

### `tinc` CLI 控制命令
| 命令 | 说明 |
| :--- | :--- |
| `tinc ls [--json]` | 列出所有窗口、标签与窗格状态 |
| `tinc new [--env K=V] [--tag T]` | 新建标签（可选注入环境变量与语义标签） |
| `tinc split [--tag T]` | 水平/垂直拆分窗格 |
| `tinc send [--paste] [--tags t1,t2]` | 向指定或批量标签窗格发送输入（阻塞时自动拒绝） |
| `tinc wait [--tags t1,t2]` | 事件驱动等待窗格命令完成 |
| `tinc capture [--last-command] [--ansi]` | 抓取最近输出或上一条 OSC 133 命令块输出 |
| `tinc preview [--close] <file...>` | 进程内调起 macOS Quick Look 速览（支持 `-` 标准输入） |
| `tinc mcp [--print-config]` | 启动内置 stdio MCP Server 或打印客户端配置 |
| `tinc hooks` / `tinc skill` | 安装/同步本地与远端 Agent Hooks 与 Skill |
| `tinc focus` / `close` / `clear` / `zoom` / `rename` / `tag` / `status` | 窗格焦点、开关、清屏、最大化、重命名、标签与状态管理 |

### `acp-tty` 独立工具命令
| 命令 | 说明 |
| :--- | :--- |
| `acp-tty [--agent <id> \| --cmd <prog> [args]] [--model <m>] [--effort <e>] [--approve] [--no-tinc-mcp] [--once] [--quiet] [prompt]` | 连接任意 stdio ACP 服务，提供交互式 TUI 或单次执行 |
| `acp-tty list [--json] [--probe]` | 列出本机 ACP 服务并可选并行握手探活 |
| `acp-tty probe [<id> \| --cmd ...]` | 探活指定 ACP 服务并返回协商能力 |
| `acp-tty md-render [--auto \| --force] [--tty]` | 自动识别 stdin 中的 Markdown 并流式渲染为 ANSI 与 OSC 8 链接 |

### 语义终端协议
| 协议 | 用途 |
| :--- | :--- |
| **OSC 133** | 命令块边界、工作目录、退出码、耗时与可折叠输出块 |
| **OSC 7501** | Agent 运行/审批/完成状态、窗格顶部进度条与系统通知/提示音 |
| **OSC 7502** | 远程行内 Agent 流式 Markdown 边界标记（由本地 `tinc-pty` 透明经 `acp-tty md-render --tty` 渲染） |
| **OSC 1337 / Kitty** | 终端窗格内联图片渲染（PNG / JPEG / GIF / WebP / BMP / HEIC） |

---

## 仓库结构

Tinc 采用「独立主仓 + 只读上游子仓」架构，对上游 Winc 保持 **零侵入**：

```text
Tinc/
├── Cargo.toml                  # 独立 Workspace（exclude vendor/winc）
├── VERSION                     # Tinc 独立版本号
├── crates/
│   ├── tinc/                   # 二进制入口（GUI + CLI + MCP）
│   ├── tinc-app/               # 核心桌面应用（零 Markdown 解析依赖）
│   ├── tinc-pty/               # 独立零 GUI 终端辅助进程、--daemon 保活与 OSC 7502 过滤
│   └── acp-tty/                # 独立零 GUI 通用 ACP 桥接器与流式 Markdown 渲染器
├── shims/                      # 上游 winc-* 轻量替代与零拷贝封装层
│   ├── winc-config/            # 零拷贝挂载 winc-config（链接精简版 shims）
│   ├── winc-theme/             # 零拷贝挂载 winc-theme（链接精简版 shims）
│   ├── winc-i18n/              # 静态有序词条表（免 Fluent 运行时开销）
│   ├── winc-preview/           # 轻量图片解码/缩放（macOS ImageIO / Linux gdk-pixbuf）
│   ├── winc-version/           # 读取根目录 VERSION
│   ├── winc-backend/           # 纯本地路径桩
│   ├── winc-editor/            # 轻量查找/行列解析桩
│   ├── winc-syntax/            # 主题标记占位桩
│   ├── winc-json/              # acp-tty 用 winc-config Json 零拷贝最小封装
│   └── winc-core-min/          # acp-tty 用 winc-core fence 零拷贝最小封装
├── xtask/                      # macOS 应用包/DMG、Linux 安装/卸载与 Headless 远端工具包打包
└── vendor/
    └── winc/                   # Git Submodule -> DEEIX-AI/Winc (dev)
```

---

## 本地构建与开发

### 克隆仓库
```bash
git clone --recursive https://github.com/neithern/Tinc.git
cd Tinc
```
如未加 `--recursive`，可补执行：
```bash
git submodule update --init --recursive
```

### 检查与测试
```bash
# 校验上游子仓挂载路径
cargo xtask check-links

# 构建与静态检查
cargo build --offline -p tinc-pty -p tinc -p acp-tty
cargo clippy --offline -p tinc-pty -p tinc-app -p acp-tty -p xtask -- -D warnings

# 运行单元测试
cargo test --offline -p tinc-stub-preview -p tinc-pty -p tinc-app -p acp-tty -p xtask

# 修改 `crates/tinc-app/assets/agents/*.svg` 后更新已入库的图标光栅化数据
cargo xtask agent-icons
```

### 打包与安装

**macOS（`.app` / `.dmg`）**：
```bash
# 构建并签名 Tinc.app（产物位于 target/release/bundle-tinc/Tinc.app）
cargo xtask tinc-app

# 生成安装镜像 DMG
cargo xtask tinc-dmg
```

**Linux（本地安装 / 卸载）**：
```bash
# 安装到 ~/.local（二进制、.desktop 与图标）；加 --system 可安装到 /usr/local
cargo xtask linux-install

# 卸载
cargo xtask linux-uninstall
```
> GitHub Releases 同时提供 Linux `x86_64` / `aarch64` 的 `.tar.gz`、`.rpm` 与 `.deb` 预构建包。

**Headless 远端协作工具包（无桌面服务器）**：
```bash
# 打包零 GUI 的 tinc-pty + acp-tty 为 dist/tinc-remote-<os>-<arch>.tar.gz
cargo xtask remote-pack
```

### 同步上游 Winc
```bash
git submodule update --remote vendor/winc
cargo xtask check-links
cargo build --offline -p tinc-pty -p tinc -p acp-tty
cargo test --offline -p tinc-stub-preview -p tinc-pty -p tinc-app -p acp-tty -p xtask
```

---

## 许可证

本项目基于 [GPL-3.0-or-later](LICENSE) 协议开源。
