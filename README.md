# Tinc

面向 **AI Coding Agent** 与现代命令行工作流的轻量级独立 macOS 终端应用。

Tinc 基于 [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) 的终端与渲染底座（`winc-pty`、`winc-config`、`winc-i18n`、`cpui-render`）构建，剥离编辑器、LSP、Markdown 与插件等重型模块，专注于多终端协作、Agent 状态感知、自动化控制与原生 macOS 体验。

> **关于名字**：**Tinc** 读音同 *tink*，摹拟金属轻碰时清脆、短促的「叮当」声——寄托了这个应用同样**清脆、干脆、轻快**的产品定位。

---

## 核心特性

### 1. Agent-First 协作闭环
- **终端行内 Agent 快捷指令**：默认在空命令行提示符输入问号原位呼出行内输入条，无需切窗口即可向 19 种已安装 AI Agent 发送单次无交互指令（点击徽标或按 `Tab` 切换目标 Agent、`↑`/`↓` 翻阅最近 20 条历史、连按 `??` 无感逃逸透传原样 `?`）；支持窗格级自动续接对话（同窗格、同 Agent、同目录下后续提问自动追加对应续接参数，行内可一键切换「↩ / +」，自定义附加参数已含会话控制参数时自动退让）；兼容 Shell Vi 模式（空行按 `Esc` 后自动抑制 `?` 以放行 `Esc -> ?` 历史反向搜索），亦可在「设置 → 快捷键」绑定自定义呼出快捷键（如 `⌘/`，绑定后自动替代行首问号且支持再次按下收起）；支持自动提取上一条失败的 OSC 133 命令块上下文，并在独立 **Agent 设置页**配置总开关、默认 Agent（带官方徽标）、自动续接同窗格对话、权限模式（默认安全 / 允许修改工作区 / 全部允许）、附加 CLI 参数与实时命令预览。
- **Agent 状态边栏（`⇧⌘A`）**：可停靠、可缩放的左侧边栏，按窗格平铺展示活跃的 CLI Agent，实时识别并监控 19 种 Agent（Claude Code、Codex、Antigravity、DeepSeek、OpenCode、Grok Build、Pi、Pig 等）的运行、阻塞与完成状态，支持一键批准；对 SSH / 容器 / `herdr-core` 等远程窗格同时支持 OSC 7501、OSC 0/2 标题与屏幕特征兜底识别。
- **窗格写入保护与交互**：
  - **写入锁定（`⇧⌘L`）**：拦截外部 Agent/脚本写入，同时保留人工键盘输入。
  - **一键发送给 Agent（`⇧⌘E`）**：将选中输出或命令块直接发送至 Agent 窗格，并高亮外部写入内容。
- **语义协议支持**：
  - **OSC 133 命令块**：结构化提取命令文本、工作目录、退出码、耗时与完整输出。
  - **OSC 7501 状态与进度通知**：支持窗格顶部进度条以及「关闭 / 系统通知 / 仅提示音」三种提醒模式。

### 2. 内置 MCP Server 与自动化 CLI
GUI 启动时会自动创建仅当前用户可读写的本地 Unix Domain Socket，并向终端内注入 `TERM_PROGRAM=tinc`、`TINC_SOCKET`、`TINC_WINDOW`、`TINC_PANE` 环境变量：
- **内置零依赖 MCP Server**：通过 `tinc mcp` 启动标准 stdio JSON-RPC 2.0 服务（可用 `tinc mcp --print-config` 打印客户端配置）。
- **独立零 GUI 通用 ACP 桥接器与流式 Markdown 渲染器（`acp-tty`）**：随 `Tinc.app/Contents/MacOS/acp-tty` 一并分发，不链接任何 GUI 框架，可独立在任意终端或 Linux 远端机运行：
  - **三层 ACP 服务发现与探活**：内置常见本地 ACP 预设（`dsh` / `DeepSeek Harness.app`、`opencode`、`goose`、`kiro`、`kimi`、`qwen`、`gemini`、`copilot`、`claude-acp`、`codex-acp`），支持 `~/.config/acp-tty/servers.json` 自定义服务与 `--cmd` 直连；`acp-tty list [--json] [--probe]` / `acp-tty probe` 支持并行发送标准 ACP `initialize` 真实握手探活（Tinc 菜单中的 `DeepSeek (TTY)` 仅在本机探活通过时展示）。
  - **极简交互 TUI 与 Tinc 深度联动**：支持 `/model`、`/thinking`、`/clear`、`/help`、`/quit` 斜杠命令与内联选择器，原生输出 OSC 7501 状态/权限审批、OSC 133 可折叠工具块（`▸` 前缀默认自动折叠）与 `#`/`##` Markdown 标题折叠、OSC 7/2，并在 ACP `session/new` 时自动注入 `tinc mcp`（可用 `--no-tinc-mcp` 关闭）。
  - **流式 Markdown 管道渲染（`acp-tty md-render`）**：零拷贝复用上游 `winc-preview::markdown`，自动探测 stdin 中的 Markdown 与 ANSI/JSON/diff/纯文本，流式输出 Unicode 框线对齐表格、任务勾选框、GFM 提示块、emoji 短码、`==高亮==`、CJK 强调与 OSC 8 可点击链接；本地行内 `?` 快捷 Agent 任务自动通过 `| acp-tty md-render` 管道接入，`tinc-app` 主程序本身彻底剥离 Markdown 解析。
- **多 Agent Hooks 与 Skill 安装**：内置 `tinc hooks`（一键安装本地 Claude / Codex / Antigravity → OSC 7501 桥接，并支持 `tmux` DCS 透传与 `tinc hooks --print-remote | ssh <host> sh` 远端零依赖部署）与 `tinc skill`（支持 19 种常见 Agent 的 Skill 安装）。
- **完整的 CLI 控制命令**：
  - `tinc ls [--json]`：列出所有窗口、标签与窗格状态
  - `tinc new [--env KEY=VAL]` / `tinc split`：新建标签（支持注入环境变量）或水平/垂直拆分窗格，支持绑定语义 `--tag`
  - `tinc send [--paste] [--tags <t,t>]` / `tinc wait`：向指定窗格或批量标签窗格发送文本（可选括号粘贴编码）并事件驱动等待完成（阻塞时自动拒绝发送）
  - `tinc capture [--last-command] [--ansi]`：抓取最近终端输出（可选保留 ANSI SGR 样式/颜色）或上一条 OSC 133 命令块输出
  - `tinc preview [--close] <file...>`：进程内调起 macOS 原生 Quick Look（`QLPreviewPanel`）速览图片、PDF、音视频与文档（支持 `-` 标准输入与 `--close` 关闭，无 GUI 时自动回退 `qlmanage`）
  - `tinc focus` / `tinc close` / `tinc clear` / `tinc zoom` / `tinc rename` / `tinc tag` / `tinc status`
  - `acp-tty [--agent <id> | --cmd <prog> [args]] [--model <m>] [--effort <e>] [--approve] [--no-tinc-mcp] [--once] [--quiet] [prompt]`：连接本机任意 stdio ACP 服务，提供交互式 TUI 或单次无交互执行
  - `acp-tty list [--json] [--probe]` / `acp-tty probe [<id> | --cmd ...]`：列出并握手探活本机可用 ACP 服务
  - `acp-tty md-render [--auto | --force]`：自动探测 stdin 中的 Markdown 并流式渲染为 ANSI 样式、Unicode 框线表格与 OSC 8 超链接

### 3. 终端内联图片与剪贴板协同
- **Kitty 图形协议 & iTerm2 OSC 1337**：支持在终端窗格内直接渲染 PNG、JPEG、GIF、WebP、BMP、HEIC 等内联图片；在 macOS 上通过轻量替代层 `shims/winc-preview` 直接调用系统 **ImageIO / CoreGraphics** 解码与高质量缩放，不引入第三方重型图像库。
- **剪贴板图片/文件粘贴与 SSH 自动上传**：
  - 本地终端粘贴截图或文件时自动落盘并插入转义路径；
  - SSH 窗格（包括手动 `ssh` 与 `herdr-core` 远端）自动复用 OpenSSH `ControlMaster` 后台分块上传，支持实时进度条与取消。

### 4. 现代终端体验（继承自 Winc）与 macOS 原生打磨
- **命令块交互体验（基于 OSC 133）**：
  - **命令吸顶（Sticky Command Header）**：向下滚动长输出时，当前命令行自动吸附在窗格顶部并带阴影提示，随时清楚正在查看哪条命令的输出；
  - **命令输出折叠**：支持折叠/展开任意命令块的冗长输出（收起为紧凑的折叠行胶囊），并支持一键复制单条命令输出或按命令块快速跳转；
  - **状态色带与执行耗时**：窗格左侧色带直观区分运行中、成功与失败命令，行尾实时标注退出码与执行耗时。
- **高效浏览与自研渲染**：
  - **终端查找与全局查找**：支持单窗格查找条（`⌘F`，区分大小写 `Aa`、全字匹配 `ab`、正则表达式 `.*` 及滚动条刻度），以及 `⇧⌘F` 跨标签/跨窗格全局查找面板（命令面板样式预览与一键跳转定位）；
  - **链接与路径直达**：支持 OSC 8 超链接、纯文本 URL 与本地文件路径（含 `path:line:col`）`⌘+悬停` 多行下划线预览与点击直达，并支持 `⇧⌘U` 键盘 Hint 模式（`Shift+字母` 复制链接）；
  - **CPUI 渲染引擎**：原生支持宽字符与 Emoji 组合序列、Powerline 矢量符号精准衔接、最低对比度保护以及高帧率流畅滚动。
- **岛屿式分屏与标签栏**：终端分屏窗格采用岛屿卡片布局（单标签上限 9 窗格），窗格右上角悬停浮动工具栏支持拆分与锁定，并在多窗格时自动显示关闭与放大/还原按钮；顶部标签栏采用按名称自适应宽度的分段胶囊样式，统一标题优先级（手动重命名 > 活跃 Agent > OSC 0/2 > 目录/默认名，零后端前缀杂音），仅在顶栏标签胶囊与多窗格悬停缩略格子上对 Herdr 本机/远程与断线叠加极低透明度主题语义微染色（普通本地与本地保活保持 0% 主题原色），并将后端归属收进悬停 Tooltip 右侧副行（`本地终端` / `本地保活` / `Herdr · 跨端会话` / `Herdr · {machine}` / `Herdr · 已断开`）。
- **会话保活与 Herdr 跨端后端**：在「设置 → 集成」分为两个正交分组，支持同窗混排：
  - **会话保活**（独立零 GUI `tinc-pty --daemon`）：提供 `关闭`（直连 `tinc-pty` 管道，支持异常退出输出录制与重启回放）/ `仅活跃`（默认，仅保活运行中命令或 Agent，关窗或退出时自动结束空闲 Shell 与已退出窗格）/ `全部`（无损保活全部本地终端，含空闲 Shell、画面、scrollback 与 OSC 133/7501 状态）三档策略，零外部依赖、极低常驻内存、支持跨版本共存、自动清理已退出空壳会话及设置页一键清理后台会话；
  - **跨端与远程**（`herdr-core` / `hc`）：独立开关控制是否默认使用（不影响本地保活策略），支持远程机器托管、外部终端附加与跨端/移动端协同（`hc` 窗格严格直连 `Pipe`，不嵌套内置保活）；
  - 同时支持 `terminal.restoreSession` 会话恢复与启动目录回退、`terminal.theme` 独立终端主题，以及设置页右上角一键打开配置文件。
- **macOS 原生体验**：毛玻璃窗口背景与可调不透明度、全屏与按窗口红绿灯适配、原生菜单栏与带副标题右键菜单、全局下拉终端（Quick Terminal，支持顶部/底部/左/右/居中停靠、宽高比例、滑入/淡入动画及独立会话持久化）、macOS 辅助功能（Accessibility）选区暴露、简体中文 / 繁體中文 / 英文三语实时切换，以及多窗口/固定标签防抖持久化。

---

## 仓库结构

Tinc 采用「独立主仓 + 只读上游子仓」架构，保持对上游 Winc **零侵入**：

```text
Tinc/
├── Cargo.toml                         # 独立 Workspace（exclude vendor/winc）
├── VERSION                            # Tinc 独立版本号
├── crates/
│   ├── tinc/                          # 二进制入口（GUI + CLI + MCP）
│   ├── tinc-app/                      # 核心应用（复用 vendor/winc 终端与渲染模块，零 Markdown 解析依赖）
│   ├── tinc-pty/                      # 独立零 GUI 终端辅助进程与 --daemon 后台保活守护进程
│   └── acp-tty/                       # 独立零 GUI 通用 ACP 终端桥接器与流式 Markdown 渲染器（md-render）
├── shims/                             # 上游 winc-* 轻量替代层
│   ├── winc-config/                   # 轻量配置加载与序列化替代层
│   ├── winc-i18n/                     # 静态有序词条表替代层（免 Fluent 运行时开销）
│   ├── winc-preview/                  # 基于 macOS ImageIO 的轻量图片解码/缩放包
│   ├── winc-version/                  # 读取根目录 VERSION 的轻量版本包
│   ├── winc-backend/                  # 纯本地路径桩（截断上游重型远端服务依赖）
│   ├── winc-editor/                   # 轻量查找/行列解析桩（截断上游编辑器依赖）
│   └── winc-syntax/                   # 主题标记占位桩（截断上游重型语法高亮依赖）
├── xtask/                             # macOS 应用包与 DMG 打包工具
└── vendor/
    └── winc/                          # Git Submodule -> DEEIX-AI/Winc (dev)
```

---

## 本地构建与开发

### 克隆仓库
```bash
git clone --recursive https://github.com/neithern/Tinc.git
cd Tinc
```
如果克隆时未加 `--recursive`，可执行：
```bash
git submodule update --init --recursive
```

### 编译、检查与测试
```bash
# 类型与构建检查
cargo check --offline -p tinc -p tinc-app -p tinc-pty -p acp-tty -p xtask

# 运行单元测试
cargo test --offline -p tinc-stub-preview -p tinc-pty -p tinc-app -p acp-tty

# 校验上游子仓挂载路径
cargo xtask check-links
```

### 打包 macOS 应用与 DMG
```bash
# 构建并签名 Tinc.app（产物位于 target/release/bundle-tinc/Tinc.app）
cargo xtask tinc-app

# 生成安装镜像 DMG
cargo xtask tinc-dmg
```

### 同步上游 Winc 更新
```bash
git submodule update --remote vendor/winc
cargo check --offline -p tinc -p tinc-app -p tinc-pty -p acp-tty -p xtask
cargo test --offline -p tinc-stub-preview -p tinc-pty -p tinc-app -p acp-tty
```

---

## 许可证

本项目基于 [GPL-3.0-or-later](LICENSE) 协议开源。
