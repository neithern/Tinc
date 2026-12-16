# Tinc 开发与架构指南（AGENTS.md）

本文档面向参与 **Tinc** 开发的 AI Agent 与开发者，系统说明 Tinc 的产品定位、核心特性、与上游 **Winc** 的关系、代码复用机制、系统架构以及性能与工程约束。

---

## 1. 产品定位与核心特性

**Tinc** 是构建在 `DEEIX-AI/Winc` 终端与渲染底座之上的 **macOS 优先、轻量、Agent-First 独立终端应用**，剥离了编辑器、LSP、Markdown 预览、Git 与插件等重型功能，专注于多终端协作与 AI Coding Agent 工作流。

### 核心特性
- **Agent-First 协作闭环**
  - **可停靠/可缩放左侧 Agent 边栏（`⇧⌘A`）**：按窗格平铺展示活跃的 CLI Agent（实时识别 19 种 Agent：Claude、Codex、Antigravity、DeepSeek、OpenCode 等；远程 SSH / 容器 / `herdr-core` 窗格支持 OSC 7501、标题与屏幕特征兜底识别），支持一键批准、外部写入高亮、窗格写入锁定（`⇧⌘L`，拦截外部写入但允许人工输入）、选中内容/命令块一键发送给 Agent（`⇧⌘E`）以及 `tmux` DCS 透传与 `tinc hooks --print-remote` 远端部署；多窗格缩略小网格浮窗由顶部多窗格标签悬停触发。
  - **内置零依赖 MCP Server（`tinc mcp`）**：通过 stdio 提供标准 JSON-RPC 2.0 MCP 服务，暴露 9 个带 `readOnlyHint`/`destructiveHint` 注解的工具，直接桥接本地 Unix Socket IPC。
  - **本地 Unix Socket IPC & CLI**：GUI 启动时创建仅当前用户可读写的 Unix Domain Socket，并向每个 PTY 注入 `$TINC_SOCKET`、`TINC_WINDOW`、`TINC_PANE`、`TERM_PROGRAM=tinc`，支持 `tinc ls / new / split / send / wait / capture / focus / close / clear / zoom / tag / cat / preview`。
  - **语义协议支持**：支持 OSC 133 命令块结构化提取（命令文本、CWD、退出码、耗时、输出）以及 OSC 7501 任务状态/进度通知（关闭 / 系统通知 / 仅提示音）。
- **双终端后端**
  - **内置 `winc-pty` 后端（默认）**：低延迟本地 PTY，支持崩溃/重启输出录制与回放。
  - **`herdr-core`（`hc`）后端**：采用「PTY 套壳 `hc attach`」方案，无需重写 VT 解析与渲染层即可获得跨窗口重启保活、外部终端附加及远程机器托管能力。
- **macOS 原生体验**
  - 原生顶部菜单栏、Dock 菜单、带副标题的原生右键菜单、窗口不透明度与毛玻璃（`NSVisualEffectView`）、`TrafficLights` 全屏适配、Carbon 全局下拉终端（Quick Terminal）、macOS 辅助功能选区暴露。
  - 剪贴板文件/截图粘贴：本地终端直接转义路径或落盘 PNG；SSH 窗格（含 Tinc 发起的 SSH、`herdr-core` 远端与手动 `ssh`）自动复用 OpenSSH `ControlMaster` 后台流式上传并带进度与取消。
  - 运行时多语言切换（`zh-CN` / `zh-Hant` / `en-US`）与多窗口/固定标签会话状态持久化。

---

## 2. 与上游 Winc 的关系（零侵入原则）

本仓库为独立主仓（`main` 分支），通过只读 Git Submodule 将上游 `DEEIX-AI/Winc`（`dev` 分支）挂载于 `vendor/winc/`，核心工程红线是**对 `vendor/winc/` 零修改、随时可干净 `git submodule update --remote vendor/winc`**：

1. **严格修改边界**：所有 Tinc 改动必须限定在以下目录/文件内：
   - `crates/tinc/`（二进制入口）
   - `crates/tinc-app/`（应用主体）
   - `shims/winc-*`（轻量替代层与桩 crate：`winc-config`、`winc-i18n`、`winc-preview`、`winc-version`、`winc-backend`、`winc-editor`、`winc-syntax`）
   - `xtask/` 与 `.github/workflows/`
2. **严禁修改上游子仓**：不得改动 `vendor/winc/` 下的任何文件。
3. **警惕符号链接陷阱**：`crates/tinc-app/src/` 下存在指向 `vendor/winc/crates/winc-app/src/` 的符号链接（见第 3 节）。**绝不能直接编辑符号链接指向的文件**，否则会实际修改 `vendor/winc/`；如需扩展行为，应在 `crates/tinc-app/` 自有模块中补充或包装。

---

## 3. 代码复用优先级与机制

### 复用优先级
1. **优先复用上游 Winc**：先检查 Winc 是否已有同类实现（crate 导出、符号链接或 `#[path]` 零拷贝挂载）。
2. **其次复用 Tinc 自身共享抽象**：当无法在不改上游的前提下直接复用 Winc 时，统一收口到 `crates/tinc-app/` 的公共模块，避免复制粘贴。

### 三种零侵入复用方式
- **Workspace Crate 直接依赖**（见 `crates/tinc-app/Cargo.toml`）：
  直接复用 `vendor/winc` 中的 `winc-pty`、`winc-core`、`winc-emoji`、`winc-syntax`、`winc-backend` 等上游 crate 及 `cpui-render`、`cpui-icons`。
- **轻量替代层与桩依赖（`shims/winc-*`）截断重型依赖**：
  在 `shims/` 下以同名或重映射 crate 替代上游重型实现（如 `winc-i18n` 静态有序词条表、`winc-config`、`winc-preview` 基于 macOS ImageIO、`winc-version` 读取根目录 `VERSION`，以及 `tinc-stub-{editor,backend,syntax}` 桩），彻底截断编辑器、LSP、Markdown、Git 与重型远端服务依赖，保证二进制体积与编译速度。
- **源码级零拷贝挂载**：
  - **符号链接**（保留原目录 `tests.rs` 等子模块解析）：`src/field`、`src/icons`、`src/theme`、`src/macos/{accessibility,display_link,pasteboard,text_input}`、`src/app/terminal/{locate,tab}.rs` 等指向 `vendor/winc/crates/winc-app/src/`。
  - **`#[path]` 挂载**：`src/macos.rs` 挂载 `vendor/winc/crates/winc-app/src/macos/{files.rs,window.rs,tests.rs}`；`src/view.rs` 挂载 `vendor/winc/crates/winc-app/src/view/{shaped.rs,controls.rs,fields.rs}` 及终端渲染核心（`grid.rs`、`powerline.rs`、`cursor.rs`、`images.rs`）。
  - **最小适配层**：在 `src/lib.rs` 中提供轻量 `winc::WindowProxy` 与 `layout::traffic_lights_end` 供挂载模块回写状态。

---

## 4. 系统设计架构与模块布局

### 双入口模型
- `crates/tinc` → `tinc_app::run()`（`crates/tinc-app/src/lib.rs`）
  - 命令行命中控制子命令（如 `ls`、`send`、`wait`、`mcp` 等）时，进入 `cli.rs` / `mcp.rs` 以无界面 CLI 模式执行并退出。
  - 否则进入 `shell.rs` 启动多窗口 `winit` 事件循环。

### `crates/tinc-app/src/` 核心模块划分
- **窗口与事件循环**：`shell.rs`（多窗口管理、下拉终端、全局热键、启动预热、退出刷盘）。
- **应用状态与业务（`app/`）**：
  - `app.rs` / `app/state.rs`：核心 `TincApp` 状态、独立配置/偏好/会话持久化。
  - `app/render_loop.rs`：驱动渲染帧、防抖定时刷盘、后台通道轮询。
  - `app/tabs.rs` / `app/layout.rs` / `app/geometry.rs`：多标签、递归分屏树与命中区域计算。
  - `app/terminal.rs` & `app/terminal/`：终端窗格状态、OSC 133/7501 解析、链接定位、搜索（`app/find.rs`）。
  - `app/helper.rs` / `app/output.rs`：`winc-pty` 辅助进程通信与崩溃/重启输出录制回放。
  - `app/hc.rs` / `app/hc_ops.rs`：`herdr-core` 双后端集成、生命周期桥接与断线重连。
  - `app/agent_panel.rs`：Agent 识别、状态汇总与边栏交互。
  - `app/paste.rs` / `app/ssh_config.rs`：剪贴板文件/截图处理与 SSH 远端流式上传。
  - `app/settings.rs` / `app/keyboard.rs` / `app/mouse.rs` / `app/menu_ops.rs` / `app/ipc_ops.rs`：设置页、输入路由、菜单命令与 IPC 请求分发。
- **渲染视图层（`view.rs` & `view/`）**：
  - 基于 `cpui-render` 的自绘 UI：`view/terminal.rs`、`view/agent_panel.rs`、`view/agent_icons.rs`、`view/settings.rs`、`view/confirm.rs`、`view/tooltip.rs`。
- **控制通道与平台桥接**：
  - `ipc.rs`（Unix Socket 服务端/客户端）、`mcp.rs`（stdio MCP Server）、`cli.rs`（CLI 子命令）、`agent_setup.rs`（多 Agent Hooks/Skill/MCP 探测安装）。
  - `macos.rs`（AppKit/Carbon 原生菜单、外观/毛玻璃、热键、剪贴板原始数据与后台转码）、`paths.rs`（Tinc 独立配置与缓存目录）、`i18n.rs` & `i18n/zh_hant.rs`（多语言文案）。

---

## 5. 性能与运行时开销约束

为保持 Tinc 极快的启动速度、60–120Hz 流畅渲染与低内存/低 CPU 占用，所有新增或修改代码必须遵守以下准则：

### 渲染热路径（零 I/O、零重复分配）
- **禁止在 `view::draw` 链路执行磁盘 I/O、子进程调用或全量重算**。
- **文本截断**：使用 `view::fit()` 的 `O(log N)` 二分查找与单缓冲 `String` 复用，禁止逐 grapheme 测量宽度。
- **图标与列表缓存**：
  - Agent SVG 图标光栅化与着色按 `(agent, color, px)` 缓存（`view/agent_icons.rs`）。
  - Agent 面板条目与展示行预格式化后缓存，仅在窗格/状态变更时失效重建（`poll_terminal` 对高频 `Frame` 采用 150ms 节流失效，且单轮消息消费受 5ms 时间片预算约束）。
- **设置与分组缓存**：无背景动画时复用静帧 `backdrop` 截图，避免打开设置页时每帧重绘背后完整终端；`Page::sections()` 返回静态 `&'static [SettingSection]`，热路径零堆分配。
- **搜索正则与增量调度**：正则模式与搜索结果仅在查询或选项变化时重新编译；PTY 持续输出时仅增量重扫尾部脏行，切片扫描（`find_tick`）在 `next_wake` 中调度而非绑定 `redraw()`。

### 主线程零阻塞（所有耗时工作下沉后台线程）
- 系统字体枚举：启动时通过后台线程（`tinc-fonts-warmup`）预热缓存；设置页不阻塞主线程。
- 集成页探测与操作（CLI/Hooks/MCP/`hc` 状态、Agent 安装、默认终端切换）：均在后台线程执行并带 **30s TTL 缓存**，完成后通过 `wake()` 回传更新 UI。
- `⌘+悬停` 链接与本地路径探测：按 `(pane_id, line_no, col, link_mod)` 缓存命中，`exists`/`canonicalize`/`is_file` 检查下沉 `tinc-link-probe` 后台线程 + 5s TTL 有界缓存。
- `~/.ssh/config` 主机扫描：通过 `local_ssh_hosts_cached()` 在启动时后台预热并带 **30s TTL 缓存**，连接菜单直接读取缓存并在过期时异步刷新。
- 剪贴板截图粘贴：主线程仅通过 `macos::pasteboard_image_raw()` 拷贝原始 `public.png` / `public.tiff` 字节，耗时的 `TIFF → PNG` 编码（`macos::tiff_to_png`）统一放到后台线程（自带 `autoreleasepool`）执行。
- SSH 远端上传：`ps` 进程探测、文件 `metadata` 检查、`hc` 机器目标解析及 64 KiB 分块流式传输全部在后台线程完成，进度事件按 ~80ms 节流回传。

### 磁盘 I/O 与路径缓存
- `$HOME` 与 `hc` 可执行文件路径在进程内缓存（`paths::cached_home()`、`hc::resolve_hc_bin()`），避免高频读取环境变量或重复扫描 `PATH`。
- `config.json`、`prefs.json`、`hc.json` 与 `state.json` 采用**防抖写盘**（400ms / 脏标记去重），并经由单写者后台线程（`paths::enqueue_write_atomic`）按路径去重合并落盘；关闭设置页、打开配置文件及应用退出前调用 `paths::flush_async_writes()` 排空队列。

### 并发边界与容错
- **IPC 安全与保护（`ipc.rs`）**：Socket 与 pointer 文件隔离在 `0o700` 校验的私有子目录（`$TMPDIR/tinc-ipc-<uid>/`）；并发连接上限 `MAX_CONCURRENT_IPC = 32`（CAS 原子计数 + RAII 守卫，超限返回 `too_many_connections`）；服务端与客户端读取均受 `MAX_IPC_LINE_BYTES = 1 MiB` 单行上限保护。
- **`herdr-core` 超时、代际校验与重连退避（`app/hc.rs`、`app/hc_ops.rs`）**：`hc_run` 具备 15s（远程 30s）超时强杀保护；`hc_panes` 维护递增 `generation` 序号以丢弃已关闭/重建窗格的过期异步事件；不可达时采用指数退避（2s → 4s → 8s → 16s → 30s 封顶），连接恢复后重置计数。

---

## 6. 开发、验证与提交规范

- **国际化（i18n）规范**：
  - 源语言以**简体中文**为主，支持简体中文（`zh-CN`）、繁體中文（`zh-Hant`）与英文（`en-US`）。
  - 共用词条优先复用 `winc-i18n`（`t!("key")`）；`shims/winc-i18n/src/messages.rs` 是按 key 严格字典序排列的静态二分查找表，同步上游 Winc 新增 `t!()` 词条时需同步补齐该表（并保持排序）。
  - Tinc 专属静态文案使用 `i18n::tr(zh, en)` 并在 `crates/tinc-app/src/i18n/zh_hant.rs` 同步补齐繁体映射；动态三语选择可使用 `i18n::pick3()`，动态 `format!` 文案须同步覆盖 `is_en()` / `is_zh_hant()` 分支。
  - 仅维护上述 3 种语言时沿用轻量 `tr()` + `zh_hant.rs` 映射表；未来若扩展第 4 种及以上语言（如日/韩文）或开放社区贡献翻译，再迁移至独立的 Fluent `.ftl` 词典。
- **构建与静态检查**：
  ```bash
  cargo check --offline -p tinc -p tinc-app
  cargo clippy --offline -p tinc-app -- -D warnings
  ```
- **单元测试**：
  ```bash
  cargo test --offline -p tinc-stub-preview -p tinc-app
  ```
  如修改了 Tinc 相关 `xtask` 代码，补充运行：
  ```bash
  cargo test --offline -p xtask tinc_dmg
  ```
- **Git 提交守则**：
  - 提交前务必检查 `git status -s`，确认没有任何 `vendor/winc/` 内部文件改动（除非明确更新子仓指针）。
  - 仅在用户明确要求时执行本地 `git commit`；除非用户明确指示，否则绝不执行 `git push`。
