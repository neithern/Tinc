# Tinc 开发与架构指南（AGENTS.md）

本文档面向参与 **Tinc** 开发的 AI Agent 与开发者，说明项目定位、上游 **Winc** 追踪机制、代码复用与模块布局、性能红线与验证规范。

---

## 1. 产品定位与核心能力

**Tinc** 是基于 `DEEIX-AI/Winc` 终端与渲染底座构建的 **跨平台（macOS & Linux）、轻量、Agent-First 独立终端应用**，剥离编辑器、LSP、Markdown 解析、Git 与插件等重型模块，聚焦多终端协作与 AI Coding Agent 工作流：

- **AI Agent 协作**：
  - 终端行内快捷指令（空提示符 `?` 呼出，支持 9 种内置核心 Agent 与自定义 CLI Agent、本机未知交互式 CLI Agent 静默 `--help` 语义自省与 Toast 一键添加、窗格续接对话、Vi 模式 `Esc → ?` 避让、自定义快捷键、失败 OSC 133 上下文拼装与独立 `Page::Agent` 设置页）。
  - 左侧可停靠/缩放单行 Agent 状态边栏（`⇧⌘A`，`36px` 行高：干净 Logo、标题、右侧 `7px` 状态点、底部 `2px` 激活色进度条与一键批准；`⇧⌘L` 写入锁定、`⇧⌘E` 发送选区/命令块与远程 SSH/容器/Herdr 兜底识别）。
  - 内置零依赖 stdio MCP Server（`tinc mcp`，9 个带 `readOnlyHint`/`destructiveHint` 注解的工具）与本地 Unix Socket IPC/CLI（`$TINC_SOCKET`、`TINC_WINDOW`、`TINC_PANE`、`TERM_PROGRAM=tinc`）。
  - 语义协议：OSC 133（命令块/折叠/耗时）、OSC 7501（状态/进度/通知）、OSC 1337 / Kitty（内联图片）、OSC 10/11/12/4 配色查询、Mode 2031（`CSI ? 996/997 n` 深浅色查询与切换实时推送）与新建窗格 `COLORFGBG` 环境变量（`15;0` / `0;15`，与终端色板 `is_dark()` 同源）。
  - 独立零 GUI 辅助进程与远端协作：
    - `crates/tinc-pty/`（`tinc-pty`）：直连 stdio 管道 + `--daemon` 单线程 `poll()` 本地后台保活守护进程（`LocalKeepAlive`: `Off` / `BusyOnly`（默认） / `All`，v6 协议支持 `AttachRole::{Desktop, Secondary, Observer}` 多客户端并发订阅、「桌面窗口尺寸优先」仲裁、`O(1)` 内存背压自愈追平、`ReleaseClient` 单帧退出移交与共享会话保护、`ReconcileDetached` 启动孤儿对账、结构化 `AttachError` 与内核 `flock` 存活锁）。
    - `crates/tinc-web/`（`tinc-web`）：独立单二进制无头保活服务与浏览器远程网关（默认 `127.0.0.1:7501`，由 `tinc serve` / `tinc web` 转发），内嵌轻量 Preact + TypeScript + `xterm.js` 前端；支持 `--mode daemon`（以 `AttachRole::Secondary` 并发直连 `tinc-pty --daemon` 多浏览器保活广播、内置无头 `$TINC_SOCKET` IPC 服务支持 CLI/MCP/`watch` 与桌面优先/无头兜底指针策略、可选 `--no-web` 纯无头模式、`winc_pty::ansi::FrameAnsiEncoder` 增量 ANSI 二进制流、Shell Integration 注入、8 套精选主题同步与写入锁）与 `--mode bridge`（通过 `tinc-ipc` 伴生桥接活跃桌面 `$TINC_SOCKET` 供手机/远程监控与审批）；采用回环免密 + 非回环 Argon2id 门禁、`Origin`/`Sec-Fetch-Site` 跨站防护、CSRF 与一次性 WS 票据，并通过独立 `[profile.gateway]`（`panic = "unwind"`）与 `build.rs` 占位资产与桌面端彻底解耦。
    - 远端 Tinc 协作：复用 SSH `ControlMaster` 静默探测远端组件与 Agent、SSH 窗格远端路径按需本地预览（≤10 MiB）、行内 `?` 输出本地 `tinc-pty` 进程内 Markdown 渲染（`OSC 7502`），以及 `cargo xtask remote-pack [--with-web]` Headless 远端工具包打包。
- **后台保活与原生桌面体验（macOS & Linux）**：
  - 本地终端支持直连 `Pipe` 与内置 `tinc-pty --daemon` 后台保活（`Off` / `BusyOnly` / `All`）；顶栏标签零轨道内边距（`TAB_PILL_HEIGHT = 36.0`、`TAB_GAP = 1.0`），统一标题优先级（`tab.name` > 活跃 Agent > OSC 0/2 > `tab.label()`）；外部会话环境（SSH / Docker / Herdr / Podman / kubectl 等，无论菜单或手动启动）由 `ipc_ops::remote_or_container_env_name` 统一归类，按环境名 FNV-1a 哈希复用上游 `Palette.badges` 前 9 个彩色槽位；本机 `sudo`/`su`/`doas`/`pkexec` 提权会话由 `tinc-pty` 按前台进程 UID（`uid == 0 && self_uid != 0`）识别为 `"Root"` 并固定使用主题危险色 `p.error`：标签背景与浮窗格子统一染色（深浅主题均激活 `0.25` / 非激活 `0.15`），窗格外框统一绘制 1px 同色圆角细边框（激活 `0.55` / 非激活 `0.30`；广播条与底部 OSC 7501 进度条均为离边缘 `2px`、圆角 `1px` 的 `2px` 细条，进度条统一 `p.accent`），标签 Tooltip 与浮窗格子右下角统一标注 `"保活"` / `"Keep-Alive"`。
  - 双维度状态模型与统一视觉符号：**会话活跃维度**（`helper::PaneSessionActivity` / `classify_pane_session_activity`）决定 `BusyOnly` 保活（未退出的运行任务、Agent 会话含空闲、外部/提权会话含空闲均为 `Active`）；**任务忙闲维度**（`AgentVisualState` 与 `ipc_ops::pane_effective_busy` / `pane_effective_mark`）决定状态圆点、呼吸动画与关窗确认（空闲 Agent 不回退至 `TabMark::Busy`，停在外部会话提示符时不亮 Busy 圆点）。全局状态语义色统一（`agent_panel::agent_state_dot_color`、`tab_bar::resolve_status_dot`）：运行中 / 忙碌（`Working` / `Busy`）=`p.accent`（蓝/主题主色）、等待 / 阻塞（`Blocked`）=`p.warning`（黄）、已完成未读（`DoneUnread` / `Finished`）=`p.git_added`（绿）、出错 / 失败（`Error` / `Failed`）=`p.error`（红）；除顶栏 Agent 图标右上角标外，各处状态点统一为 `view::STATUS_DOT_D = 7.0`，Agent Logo 下方不绘微进度条。
  - 顶栏「连接到…」与命令面板 `~` 支持零配置按需探测运行中 Docker 容器与 `herdr-core`（`hc`）终端/远程机器（15s TTL、1.5s 超时，零冷启动开销，直接以普通标签启动）。
  - 统一多模式命令面板（`⇧⌘P` / `Ctrl+Shift+P`，拼音搜索 + `>`/`@`/`~`/`/`/`:`/无前缀与全角归一化）、精选 4 套深色 + 4 套浅色内置主题（兼容自定义与历史主题配置）、跨平台统一窗口透明度与不透明度控制。
  - macOS 原生菜单栏/右键菜单、毛玻璃、`TrafficLights` 全屏适配、Quick Terminal 下拉终端、Quick Look 预览；Linux（Wayland & X11）自绘顶栏与真圆角、`wl_subsurface` 外阴影、GTK/GNOME `button-layout`/主题/字体实时监听、X11 XIM 输入法、基于 `$TINC_SOCKET` 的单实例唤醒与 `xdg-activation-v1`、Wayland DnD / Primary 粘贴 / 剪贴板 PNG 直读、自绘弹出菜单。
  - 自动隐藏/悬停加粗可拖动滚动条、统一卡片动效与悬停保活 Toast、跨窗口移动标签页、macOS / Linux 应用内带进度条升级与合并更新日志、剪贴板截图/文件粘贴与 SSH `ControlMaster` 分块上传、中/英双语实时切换（`zh-CN` / `en-US`）。

> **已移除的集成**：`DeepSeek`（`dsh`）与独立 ACP 桥接 `acp-tty` 已移除。`dsh --profile headless` 目前仅支持单任务执行与 `--session-id` 续接，缺少 `--continue`/`--resume`、交互式 TUI 与默认 MCP client（无法经 CLI 参数注入 `tinc mcp`），不足以支撑完整交互式集成；`acp-tty` 对应的启动、探测、UI 与打包发布支持面已同步删除。

---

## 2. 上游 Winc 追踪与独立演进

Tinc 已脱离 `vendor/winc/` Git Submodule，所有内化的 Winc 源码均直接位于本仓内（`crates/winc-{pty,core,emoji,config,theme,json,core-min}`、`crates/tinc-app/src/`、`crates/tinc-md/src/upstream/`、`xtask/src/dmg/`），可直接修改与维护。

为了持续跟进上游 `DEEIX-AI/Winc`（`main`）在终端、IME、基础控件、帧节奏与共享依赖上的改进，仓库通过 **方案 B（本地按需或 `/schedule` 巡检）** 追踪上游：

- **追踪清单**：`upstream/winc.toml`（记录 `synced_commit` 当前内化源码基线、`last_reviewed` 审阅游标、关注路径分组及上游 → 本地路径映射）。
- **检查更新**：`cargo xtask winc-check [--markdown] [--no-fetch]`（使用 `target/winc-upstream.git` blobless bare 缓存，自动过滤非相关编辑器/LSP/插件提交）。
- **导出补丁**：`cargo xtask winc-diff [--no-fetch] <sha...>`（仅导出关注路径的 diff 并提示对应本地文件）。
- **推进游标**：`cargo xtask winc-mark [sha]`（审阅/移植完成后更新 `last_reviewed`；若内化源码基线同步推进，同时更新 `synced_commit`）。

维护规则：
- 内化源码可本地修改，但尽量保留上游目录结构、模块边界与函数命名，便于 `winc-diff` 对照移植。
- 不得未经审阅直接整目录覆盖内化源码；应按 `upstream/winc.toml` 的关注路径分组检查差异后逐项移植，并运行必跑验证。
- 修改内化源码后需保持 `upstream/winc.toml` 的 `[mappings]` 有效（`cargo xtask check-links` 校验），并维护版权与许可证归属（见 `NOTICE`）。

---

## 3. 代码复用优先级与机制

### 复用顺序
1. **优先复用 `cpui-render` / `cpui-icons` 及本仓内化的 `crates/winc-*` 模块**。
2. **其次收口 Tinc 自身共享抽象**，避免跨模块复制粘贴。

### 现有复用结构
- **多二进制严格分层**：`crates/tinc-cli`（`tinc`）、`crates/tinc-gui`（`tinc-gui`）、`crates/tinc-pty`（`tinc-pty`）与可选 `crates/tinc-web`（`tinc-web`）完全解耦。CLI 只依赖 `tinc-support`（共享 i18n/手册/Skill/安全路径与 `flock` 锁/零 GUI 主题与环境归类表 `theme_tokens`）、`tinc-ipc`（默认仅编译轻量客户端/协议类型；`server` feature 隔离零 GUI IPC 服务端与 `WatchBroadcaster`，供 `tinc-app` 与 `tinc-web` 共享）及 `winc-json`/`winc-version`，不链接 `tinc-app`、`winit`、`cpui-render/icons`、`tinc-pty` 或 `tokio`/`axum`；`tokio`/`axum`/`argon2` 仅隔离在 `crates/tinc-web`，绝不渗入桌面端或 CLI 二进制。
- **共享终端与主题能力**：`winc_pty::ansi`（`line_to_ansi` 与 `FrameAnsiEncoder`）由桌面端 `tinc capture --ansi` 与 `tinc-web` 共用；`tinc_support::theme_tokens` 提供无 GUI 依赖的 8 套精选主题纯 RGB 色板、外部环境归类 `remote_or_container_env_name`（与 `tinc-app` 同源）与 9 种内置 Agent 元数据。
- **外部基础依赖**：直接依赖 `cpui-render`、`cpui-icons`。
- **内化基础 crate（`crates/winc-*`）**：`winc-pty`、`winc-core`、`winc-emoji`（保留与上游一致的目录结构，便于对照 `winc-diff` 移植修复）。
- **精简封装与轻量替代（`crates/winc-*`）**：
  - 内化封装：`crates/winc-config`（已裁去 `project`、`state/*`、`plugin/*`、`config/completion.rs`、`build.rs`、`plugin.schema.json`、`miniz_oxide`、`regex` 及外部 `winc-backend`/`winc-syntax` 依赖）、`crates/winc-theme`（已移除 `winc-syntax`、`winc-backend`）、`crates/winc-json`、`crates/winc-core-min` 均为仓库内自包含源码，保留原模块名以截断编辑器/LSP/Markdown/Fluent 等重型依赖。
  - 轻量替代：`crates/winc-i18n`（静态二分词条表，已裁剪未使用词条）、`crates/winc-preview`（macOS ImageIO / Linux `gdk-pixbuf` 图片解码与缩放）、`crates/winc-version`（读取根目录 `VERSION`）；原 `winc-backend`、`winc-editor` 已精简并入 `crates/tinc-app/src/winc_{backend,editor}.rs`。
- **内化的应用层模块**：`src/field`、`src/icons`、`src/view/{shaped,controls,fields}`、`src/macos/{accessibility,display_link,pasteboard,text_input,files,window,tests}`、`src/linux/{wayland,portal,x11/xim}`、`src/app/terminal/{locate,tab,cursor,images}`、`src/view/terminal/{grid,box_drawing,powerline}` 与 `crates/tinc-md/src/upstream/` 均为普通本地文件，不再使用符号链接或跨子模块 `#[path]` 挂载。
- **最小适配层**：`crates/tinc-app/src/lib.rs` 提供 `winc::WindowProxy` 与 `pub(crate) use winc_theme as theme;`。

---

## 4. 模块布局

### 入口与零 GUI 子包模型
- `crates/tinc-cli`（`tinc` 二进制）→ 轻量 CLI 客户端：控制子命令经 `tinc-ipc` 访问本地 Socket；`mcp` 运行 stdio JSON-RPC；`skill` / `preview` / `--help` / `--version` 纯本地；`serve`（默认附带 `--mode daemon`）与 `web` 经共享 `locate_sibling_binary` 转发到同目录或 `$TINC_WEB` 下的 `tinc-web`；无参数或路径/`ssh://` 时先 IPC `activate` 唤醒已有实例，失败再启动同目录 `tinc-gui`（`TINC_GUI` 可覆盖）。
- `crates/tinc-gui`（`tinc-gui` 二进制）→ `tinc_app::run()`（`crates/tinc-app/src/lib.rs`）：进入 `shell::run()` 启动多窗口 `winit` 事件循环，并持有 `TincApp`、桌面 IPC Server（`AlwaysClaim`）与平台依赖。
- `crates/tinc-support` / `crates/tinc-ipc`：无 GUI 依赖的共享纯数据（i18n、CLI 手册、Agent Skill/MCP 文档、安全路径与 `flock` 存活锁 `lock`、8 套主题与外部环境表 `theme_tokens`）与 IPC 协议类型/客户端/可选 `server` 服务端层（支持显式 Socket 路径 `send_request_to` / `stream_request_to`、`PointerPolicy::{AlwaysClaim, ClaimIfVacant, Never}` 与独立 `WatchBroadcaster`）。
- `crates/tinc-web`（`tinc-web` 二进制）→ 无头保活服务与浏览器远程网关：`src/{config,auth,util,error,bridge,daemon,ipc_headless,backend,http,ws,main}.rs`、`build.rs`（无 `web/dist` 时自动写入占位资产不阻塞无 Node 环境的 `clippy`/`test`；`--profile gateway` 或 `TINC_WEB_REQUIRE_DIST=1` 强制校验真实产物）、`web/`（Vite + TypeScript + Preact + `@xterm/xterm`）与 `tests/smoke.sh`。

### `crates/tinc-app/src/`
- **多窗口外壳（`shell.rs` & `shell/`）**：
  - `shell.rs`：`TincEvent`、`WindowSlot`、`TincShell` 初始化、后台 `spawn_pty_prewarm`（`Daemon` 与 `Pipe` 统一后台并行）、延迟预热/分线程探测（`tinc-startup-probe` 与 `tinc-agent-probe` 独立并行）、自动更新与 `run()`。
  - `shell/windows.rs`：窗口定位、普通/设置/下拉终端创建与聚焦、`drop_closed` 与统一退出收尾 `prepare_app_exit`。
  - `shell/events.rs`：`ApplicationHandler<TincEvent>` 与菜单命令分发 `handle_menu_command`。
  - `shell/ipc_dispatch.rs`：Unix Socket IPC 路由与窗格定位。
  - `shell/state_sync.rs`：多窗口状态快照落盘；配置/偏好与搜索历史/最近远程主机均以 `TincShell` 为权威，由自带基准快照与 `revision`/`change_seq` 的 `SettingsChange` 事件提交合并（丢弃陈旧/乱序提交；MRU 历史三路合并保留并发新增并传播清空）；`shell/tests.rs` 单元测试。
- **应用状态与业务（`app.rs` & `app/`）**：
  - `app.rs` / `app/init.rs` / `app/ui_state.rs` / `app/clipboard.rs` / `app/appearance.rs` / `app/state.rs`：`TincApp` 核心状态、窗口构造与挂载、装箱状态子结构、剪贴板系统句柄、主题调色板/字体/窗口外观与配置 `adopt_*` 同步、会话持久化；主题与体积守卫测试独立在 `app/palette_tests.rs`。
  - `app/render_loop.rs` & `app/render_loop/{wake,frame,damage,visual_diff,settings_damage,tests}.rs` / `app/frame_damage.rs` / `app/damage_ink.rs` / `app/activity.rs` / `app/visual_diff.rs` / `app/scroll_blit.rs`：VSync `DisplayLink` 帧合并、16 矩形/60% 局部脏区聚合、CPUI 风格 ink 计算、活动指示器（转菊花步进节拍/不确定进度条）注册、顶栏/侧栏行级视觉差分、`cpui-render` `scroll_next_frame` 视口像素搬移与单窗格行级增量重绘、防抖刷盘与定时唤醒。
  - `app/tabs.rs` / `app/layout.rs` / `app/geometry.rs`：多标签与跨窗口移动标签、嵌套分屏树、命中区域计算与统一滚动条自动隐藏/悬停加粗状态机（`ScrollbarUiState`）。
  - `app/terminal.rs` & `app/terminal/` / `app/find.rs`：终端状态、OSC 133/7501、链接定位、单窗格与全局查找。
  - `app/helper.rs` / `app/output.rs`：`PtyTransport`（`Pipe` / `Daemon`）、`DaemonPool` 与崩溃输出录制回放。
  - `app/agent_panel.rs` / `app/inline_agent.rs` / `app/paste.rs` & `app/paste/{ssh_control,ssh_upload}.rs` / `app/remote_collab.rs` / `app/ssh_config.rs` / `app/connect_sources.rs`：Agent 边栏、行内快捷指令、剪贴板与 SSH 上传、远端能力静默探测与文件预览、`~/.ssh/config` 与 Docker/`hc` 按需连接源发现。
  - `app/settings.rs` & `app/settings/{actions,prefs,lifecycle}.rs` & `app/settings/prefs/{agent_probe,persist}.rs` / `app/palette.rs`（统一多模式命令面板与拼音索引）/ `app/popup_menu.rs`（非 macOS 自绘弹出菜单）/ `app/shortcuts.rs` / `app/keyboard.rs` & `app/keyboard/{on_key,encode,ime,inline_agent,link_hints,settings_nav,shortcuts,tab_hints}.rs` / `app/mouse.rs` / `app/menu_ops.rs` / `app/ipc_ops.rs` / `app/update.rs` & `app/update/{macos,linux,tests}.rs`。
- **视图与平台桥接**：
  - `view.rs` & `view/{text,widgets,card,chrome,terminal,agent_panel,agent_icons,settings,confirm,tooltip,popup_menu,tests}`；所有水平进度条统一复用 `view::draw_progress_bar` / `draw_progress_bar_colored`（支持 `Some(ratio)` 确定进度与 `None` 不确定态滑动加载），设置页操作行统一复用 `view::settings::widgets::draw_settings_row_progress`，并通过 `app/activity.rs` 的活动指示器注册表统一记录精确矩形、按 CPUI 步进节拍（8 步/圈、每步 125ms）与 `spinner_targets()` 可见性驱动动画帧。
  - `ipc.rs` & `ipc/{server,client}.rs`（薄封装复用 `tinc-ipc` `server` feature 的请求解析、短请求线程池与 `WatchBroadcaster`，采用 `PointerPolicy::AlwaysClaim` 桌面优先策略，统一承载 CLI / MCP / `tinc watch` / Linux 单实例唤醒）、`worker.rs`（进程级懒启动常驻 worker 封装）、`agent/{mod,command,setup}.rs`、`macos.rs` & `macos/{menus,quick_terminal,quick_look,appearance,announce}.rs`、`linux.rs` & `linux/{chrome,wayland_dnd,wayland_shadow,x11}.rs`、`paths.rs`；GUI 复用 `tinc-support::{i18n, manual, agent}`。

### `crates/tinc-pty/src/`
- `server.rs`：`ServerConfig`、`DaemonServer` 调度与 `run_server` / `run_stdio_pipe` 主循环。
- `server/{conn,session,spawn,tests}.rs`：Unix/stdio 连接层、受管会话与快照、Unix PTY 派生与 Shell 集成注入、集成/单元测试。
- `client.rs`、`protocol.rs`。

---

## 5. 性能与运行时约束

### 渲染热路径（零 I/O、零逐帧堆分配）
- 禁止在 `view::draw` 链路执行磁盘 I/O、子进程调用或全量重算。
- 禁止在 `view::draw` 热路径或逐行/逐格循环中直接 `format!()` 或构造临时 `Vec<String>::join()`；复用 `ScratchState.text`（注意及时释放借用）或小栈缓冲。
- 文本截断使用 `view::fit()` 的 `O(log N)` 二分与单缓冲复用；图标按 `(agent, color, px)` 缓存；Agent 面板条目缓存且对高频 `Frame` 采用 150ms 节流失效 + 5ms 消费时间片预算。
- 无背景动画时设置页复用静帧 `backdrop`（仅光栅层裁剪卡片，不冻结视图层交互状态）；`Page::sections()` 返回静态切片；局部动画与光标闪烁统一经 `app/frame_damage.rs`（`FrameDamage` 安全合并）+ `frame.damaged(rect)` 区域/逐行守门 + `partial_frame` 命中表复用降低 CPU 开销。

### 新增控件 / 浮层 / 动画接入规范
- **帧节拍归类**：严禁绕过 `render_loop` 自建高频定时器或直接连续调用 `request_redraw()`。短时过渡/退场动画须接入 `has_active_transition_animation()` + `prepare_frame(now)`（退场清理统一放入 `expire_finished_leaving()`）；转菊花与不确定进度条须通过 `app/activity.rs::ActivityRegistry` 在绘制时登记槽位与精确 ink 矩形：转菊花按 CPUI 步进节拍（8 步/圈，每步 125ms，只在步进边界重绘），不确定进度条连续扫过（无过渡动画时独立驱动）。所有动画须尊重 `animations_enabled()`，并在窗口最小化/完全遮挡时停止唤醒（0 FPS）。
- **局部脏区与安全退化**：持续微动画优先通过 `FrameDamage` / `request_damage_rects()` 申报最小受损矩形（严禁粗暴包围盒合并 L 形区域；总面积 > 60% 或矩形数 > 16 自动退回 `Full`）；脏区必须按 `app/damage_ink.rs` 规则覆盖内容矩形 + 文本 2px 抗锯齿余量 + 描边/焦点环 + 阴影扩散后再与 clip 求交。**任何新增的跨区浮层、弹窗、遮罩或进出场动画**，必须同步登记到 `has_blocking_overlay_for_partial_damage()`（若遮挡/改变设置页背景还须同步 `settings_overlay_bg_animating()`）；新增顶层区域或长列表须在 `view::draw` 中使用 `if partial && !frame.damaged(rect) { return/continue; }` 守门；顶栏/侧栏等行级状态变化可接入 `app/visual_diff.rs`（几何变化必须回退 Full 以重建命中表）。
- **`scroll_next_frame` 像素搬移兼容**：凡叠加在终端窗格内部或上方的新控件/浮层（角标、浮动栏、吸顶条、Toast、侧轨、引导卡等），须同步接入 `app/scroll_blit.rs`：稳态浮层提供含阴影/描边外扩的外包矩形（与视图层共用几何函数），未建模或动态状态须纳入 `PaneViewportSnapshot::state_hash` 或调用 `scroll_blit.invalidate_content()` 退回整帧，防止像素搬移造成残影；窗格内搬移区域须满足物理像素对齐（`align_rect_inward` / `snap_to_pixel`）与圆角安全内缩。
- **底色层与渲染器生命周期**：不透明主窗口的窗格底色由 `prepare_pane_base_layer()` 通过 `Renderer::base_next_frame` 统一填充，新控件勿对已声明 `base` 的大面积不透明区域重复铺底（逐像素透明模式保持 `within_rounded` / `surface_clipped`）。新增可独立隐藏/切后台的窗口或全局面板时，显隐切换须同步 `sync_renderer_visibility()`（联动 `set_occluded` / `set_foreground` / `make_idle_purgeable`），并在隐藏或重建时调用 `scroll_blit.reset_baseline()`。
- **命中表与交互状态解耦**：`app.is_partial_frame()` 为真时，严禁清空、覆写或重复追加任何命中表（`header_hits`、`agent_panel.hits`、`rail_hits`）、滚动条轨道或 `app.ime.cursor`；局部绘制期间若需临时收集容器，须复用 `ScratchState`（如 `header_hits_discard`）并保持零堆分配；凡涉及几何尺寸、增删项、滚动位置或显隐变化的交互帧一律走 `Full` 帧全量重建命中表。
- **组件与缓冲复用**：文本测量/截断复用 `measure_cached` / `ellipsize_cached` / `ScratchState`；进度条统一复用 `draw_progress_bar` / `draw_settings_row_progress`；滚动条统一复用 `draw_thin_scrollbar` / `draw_scrollbar_thumb`。新增控件的冷状态须装箱并确保 `std::mem::size_of::<TincApp>() <= 4096 B`；`TINC_PERF` 输出含 `dmg_rects(avg/max)` 与 `dmg_area(avg)`，用于核验局部脏区粒度。
- **`TINC_PERF` 量化核验**：带动画、高频刷新或大面积重绘的新控件上线前，须以 `TINC_PERF=1` 实测确认：静止时 0 FPS、微动画期间高 `partial` 占比、`slow = 0` / `skip = 0`、窗口最小化/遮挡时彻底停帧。

### 内存紧凑度与启动优化
- 冷状态装箱保持 `std::mem::size_of::<TincApp>() <= 4096 B`（由单测 `tinc_app_size_stays_compact` 守卫）；IPC/MCP 序列化统一使用 `ipc::JsonWriter`。
- 首窗创建前 `spawn_pty_prewarm` 在 `worker::run_blocking` 后台并行拉起 `Daemon`（失败就地回退 `Pipe`）或 `Pipe` 传输；首窗对 `PrewarmSlot` 只做非阻塞认领，未完成则先显示窗口并通过 `PrewarmReady` 事件异步挂接/发起 Spawn，绝不在首窗创建前阻塞等待；`tinc-pty --daemon` 仅在合法 `CtrlRequest::Hello` 后置 `had_client = true`，`cleanup_stale_sockets` 与 `connect_or_spawn_with_wake` 共用 `SpawnLockGuard` 串行化以杜绝冷启动探活竞态。自定义主题异步加载，字体列表、本地 Shell、Agent 探活与 `~/.ssh/config` 均按需在首次触达对应入口时后台异步探测，不在启动阶段抢占主线程或拉起多余子进程；多窗口与多标签错峰恢复。
- 字体枚举、集成页探测（30s TTL）、`⌘+悬停` 路径探测（`tinc-link-probe`，5s TTL）、`~/.ssh/config`（30s TTL）、剪贴板 `TIFF → PNG` 编码与 SSH 上传全部下沉后台线程，主线程零阻塞。

### 线程模型与后台任务规范
- **零外部 async 运行时（方案 B：统一 `async/.await` 编排 + 专用执行层）**：统一基于 `std::thread` / `std::sync` / `std::future`（不引入 Tokio 等外部运行时，保持冷启动与二进制体积紧凑），所有封装集中在 `crates/tinc-app/src/worker.rs`。
- **异步编排层（`worker::spawn_async` + `TaskHandle`）**：懒启动单条 `tinc-async` 调度线程，负责多步异步流程编排、`OneshotRx` `.await` 与 `Drop` 自动取消；**严禁**在 `spawn_async` 内直接调用同步阻塞 I/O，必须下沉到专用 worker 或 `worker::spawn_blocking`。
- **高频 / 专用域保留独立常驻单 worker（`crate::worker`）**：
  - 顺序消费用 `worker::FifoWorker<T>`（支持同步 `send` 与异步 `call().await`，如 `output.rs` 的 `tinc-replay-worker`）；需要去重、最新覆盖或优先级调度用 `worker::QueueWorker<Q>`（内置 `worker::LatestSlot<T>`，支持 `update` 与 `call().await`，如 `links.rs` 的 `tinc-link-probe`）。
  - 所有常驻 worker 均按首次投递**懒启动**，严禁冷启动预建空闲线程；需要批量合并且退出前可排空的写盘队列（`paths.rs` 的 `tinc-io-writer`）保留 `flush_async_writes()` 守卫。
- **零散一次性阻塞任务收口到通用阻塞线程池（`worker::run_blocking` / `worker::spawn_blocking`）**：0 → 16 线程按需惰性扩容、空闲 30s 自动回收（`tinc-bg-N`），覆盖升级检查/下载、设置探测、剪贴板转码/SSH 上传、系统通知与 `wait` 聚合等；**禁止**在业务代码里随手新增裸 `std::thread::spawn`（仅保留需同步 `.join()` 的子进程管道读取线程及 `ipc.rs` 独立连接池）。
- **并发长连接用独立受限惰性线程池**：如 `ipc.rs`（`tinc wait` 与 `tinc ls` 并发）采用有界队列 + 0 → `IPC_MAX_WORKERS` 按需扩容，并用 `AtomicUsize` + `Drop` guard 同时约束总在途数与存活 worker 数（异常退出自动补拉，全失败时内联降级）。
- **锁与异常守卫**：禁止嵌套持锁；调用 `Condvar::notify_one()` 前先释放 `MutexGuard`；统一处理锁 poison（`unwrap_or_else(|e| e.into_inner())`）；异步回包带 `generation` / `revision` 过滤过期结果并通过 `wake()` / `EventLoopProxy` 唤醒主线程；外部子进程调用须设置超时并清理句柄。

### 磁盘 I/O 与并发安全
- `$HOME` 路径进程内缓存；`config.json` 与 `state.json` 采用防抖写盘 + 后台单写者队列（`paths::enqueue_write_atomic`），退出或打开配置前调用 `paths::flush_async_writes()`。
- **IPC 保护（`ipc.rs`）**：`0o700` 私有子目录、并发上限 `MAX_CONCURRENT_IPC = 32`、单行上限 `MAX_IPC_LINE_BYTES = 1 MiB`。

---

## 6. 开发、验证与提交规范

- **国际化（i18n）**：
  - 维护 `zh-CN` / `en-US` 双语（已随上游移除内置繁体中文）；共用词条复用 `winc-i18n`（同步上游新增 `t!()` 时保持 `crates/winc-i18n/src/messages.rs` 字典序）。
  - Tinc 专属静态文案用 `i18n::tr(zh, en)`，动态双语格式化统一用两参数 `crate::i18n::tr_fmt!(zh, en)`。
- **模块治理**：
  - 单体文件超过 ~1,500–2,000 行时按职责拆分为高内聚子模块；及时清理无调用辅助函数与冗余依赖。
- **必跑验证命令**：
  ```bash
  cargo xtask check-links
  cargo clippy --offline -p tinc-support -p tinc-ipc -p tinc-cli -p tinc-md -p tinc-pty -p tinc-app -p tinc-gui -p tinc-web -p xtask -- -D warnings
  cargo test --offline -p tinc-stub-preview -p tinc-support -p tinc-ipc -p tinc-cli -p tinc-md -p tinc-pty -p tinc-app -p tinc-web -p xtask
  ```
  > 注：`cargo xtask check-links` 会自动跳过前端本地构建目录 `node_modules` / `dist`；修改 `crates/tinc-web/web/` 后需运行 `npm run typecheck && npm run build`。
- **版本升级与发版规范**：
  - 版本号唯一来源为根目录 `VERSION`（由 `crates/winc-version` 编译期读取）。
  - 第 3 位补丁号等于自当前次版本基线提交以来的累计非 merge 提交数（不含本次 `bump version` 提交本身；`0.4.x` 基线为 `de73297` `chore(tinc): bump version to 0.4.0`），通过 `git rev-list --count --no-merges de73297..HEAD` 计算。
  - 升级前须通过上述必跑验证命令，随后以 `chore(tinc): bump version to <ver>` 单独提交 `VERSION`；若需发版，使用附注标签 `git tag -a v<ver> -m "<Release Notes>"`（或 `-F <notes_file>`）写入更新日志并推送 `main` 与 `v<ver>`，触发 `.github/workflows/release-tinc-macos.yml` 与 `.github/workflows/release-tinc-linux.yml`（`.tar.gz` / `.rpm` / `.deb`，`x86_64` + `aarch64`），勿提前手动创建 GitHub Release。
- **Git 提交守则**：
  - 提交前检查 `git status -s`，确保无意外残留或未跟踪临时文件。
  - 仅在用户明确要求时执行本地 `git commit`；未经明确指示绝不执行 `git push`。
