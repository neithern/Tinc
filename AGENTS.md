# Tinc 开发与架构指南（AGENTS.md）

本文档面向参与 **Tinc** 开发的 AI Agent 与开发者，说明项目定位、上游 **Winc** 零侵入边界、代码复用机制、模块布局、性能红线与验证规范。

---

## 1. 产品定位与核心能力

**Tinc** 是基于 `DEEIX-AI/Winc` 终端与渲染底座构建的 **跨平台（macOS & Linux）、轻量、Agent-First 独立终端应用**，剥离编辑器、LSP、Markdown 解析、Git 与插件等重型模块，聚焦多终端协作与 AI Coding Agent 工作流：

- **AI Agent 协作**：
  - 终端行内快捷指令（空提示符 `?` 呼出，支持 10 种内置核心 Agent 与自定义 CLI Agent、本机未知交互式 CLI Agent 静默 `--help` 语义自省与 Toast 一键添加、窗格续接对话、Vi 模式 `Esc → ?` 避让、自定义快捷键、失败 OSC 133 上下文拼装与独立 `Page::Agent` 设置页）。
  - 左侧可停靠/缩放 Agent 状态边栏（`⇧⌘A`，支持一键批准、写入锁定 `⇧⌘L`、发送选区/命令块 `⇧⌘E` 与远程 SSH/容器/Herdr 兜底识别）。
  - 内置零依赖 stdio MCP Server（`tinc mcp`，9 个带 `readOnlyHint`/`destructiveHint` 注解的工具）与本地 Unix Socket IPC/CLI（`$TINC_SOCKET`、`TINC_WINDOW`、`TINC_PANE`、`TERM_PROGRAM=tinc`）。
  - 语义协议：OSC 133（命令块/折叠/耗时）、OSC 7501（状态/进度/通知）、OSC 1337 / Kitty（内联图片）。
  - 独立零 GUI 辅助进程与远端协作：
    - `crates/tinc-pty/`（`tinc-pty`）：直连 stdio 管道 + `--daemon` 单线程 `poll()` 本地后台保活守护进程（`LocalKeepAlive`: `Off` / `BusyOnly`（默认） / `All`，v4 协议支持 `ReleaseClient` 单帧退出移交、`ReconcileDetached` 启动孤儿对账与内核 `flock` 存活锁）。
    - `crates/acp-tty/`（`acp-tty`）：纯净通用 stdio ACP 桥接 TUI（`--cmd` 直连 + 自动补全子进程 `PATH` + 自动注入 `tinc mcp` + 整轮 OSC 133 折叠 + 运行中排队追问 + 中/英双语跟随 `TINC_LANG`）与 `md-render` 流式 Markdown 渲染器；`tinc-app` 主程序零 `pulldown-cmark` / Markdown 依赖。
    - 远端 Tinc 协作：复用 SSH `ControlMaster` 静默探测远端组件与 Agent、SSH 窗格远端路径按需本地预览（≤10 MiB）、远端已安装 `acp-tty` 时行内 `?` 自动管道 `| acp-tty md-render`，以及 `cargo xtask remote-pack` Headless 远端工具包打包。
- **后台保活与原生桌面体验（macOS & Linux）**：
  - 本地终端支持直连 `Pipe` 与内置 `tinc-pty --daemon` 后台保活（`Off` / `BusyOnly` / `All`）；统一标签标题优先级（`tab.name` > 活跃 Agent > OSC 0/2 > `tab.label()`）；外部会话环境（SSH / Docker / Herdr / Podman / kubectl 等）由 `ipc_ops::remote_or_container_env_name` 统一归类，标签背景按环境名 FNV-1a 哈希复用上游 `Palette.badges` 前 9 个彩色槽位柔和染色，并同步显示于 Tooltip。
  - 顶栏「连接到…」与命令面板 `~` 支持零配置按需探测运行中 Docker 容器与 `herdr-core`（`hc`）终端/远程机器（15s TTL、1.5s 超时，零冷启动开销，直接以普通标签启动）。
  - 统一多模式命令面板（`⇧⌘P` / `Ctrl+Shift+P`，拼音搜索 + `>`/`@`/`~`/`/`/`:`/无前缀与全角归一化）、精选 4 套深色 + 4 套浅色内置主题（兼容自定义与历史主题配置）、跨平台统一窗口透明度与不透明度控制。
  - macOS 原生菜单栏/右键菜单、毛玻璃、`TrafficLights` 全屏适配、Quick Terminal 下拉终端、Quick Look 预览；Linux（Wayland & X11）自绘顶栏与真圆角、`wl_subsurface` 外阴影、GTK/GNOME `button-layout`/主题/字体实时监听、X11 XIM 输入法、基于 `$TINC_SOCKET` 的单实例唤醒与 `xdg-activation-v1`、Wayland DnD / Primary 粘贴 / 剪贴板 PNG 直读、自绘弹出菜单。
  - 自动隐藏/悬停加粗可拖动滚动条、统一卡片动效与悬停保活 Toast、跨窗口移动标签页、macOS / Linux 应用内带进度条升级与合并更新日志、剪贴板截图/文件粘贴与 SSH `ControlMaster` 分块上传、中/英双语实时切换（`zh-CN` / `en-US`）。

---

## 2. 上游 Winc 零侵入红线

主仓（`main`）通过只读 Git Submodule 将上游 `DEEIX-AI/Winc`（`dev`）挂载于 `vendor/winc/`，必须始终保持 **`vendor/winc/` 零修改**，随时可干净执行 `git submodule update --remote vendor/winc`：

1. **允许修改的目录**：`crates/tinc/`、`crates/tinc-app/`、`crates/tinc-pty/`、`crates/acp-tty/`、`shims/winc-*`、`xtask/`、`.github/workflows/` 及根目录文档/配置。
2. **严禁修改 `vendor/winc/`**：不得改动子模块内任何文件。
3. **警惕符号链接**：`crates/tinc-app/src/` 下存在指向 `vendor/winc/crates/winc-app/src/` 的符号链接（见第 3 节），**禁止直接编辑符号链接指向的文件**；扩展行为必须在 Tinc 自有模块中包装或补充。

---

## 3. 代码复用优先级与机制

### 复用顺序
1. **优先复用上游 Winc**（crate 依赖、轻量 shim 封装、符号链接或 `#[path]` 零拷贝挂载）。
2. **其次收口 Tinc 自身共享抽象**，避免跨模块复制粘贴。

### 零侵入复用方式
- **直接路径依赖**：直接复用 `vendor/winc` 中的 `winc-pty`、`winc-core`、`winc-emoji`（以及 `xtask` 打包图标用的 `winc-preview`）与 `cpui-render`、`cpui-icons`。
- **轻量封装与桩依赖（`shims/winc-*`）**：
  - 零拷贝封装：`shims/winc-config`、`shims/winc-theme` 直接指向 `vendor/winc/crates/winc-{config,theme}/src/lib.rs`，但链接 Tinc 精简桩依赖，截断编辑器/LSP/Markdown/Fluent 等重型依赖。
  - 轻量替代与桩：`shims/winc-i18n`（静态二分词条表）、`shims/winc-preview`（macOS ImageIO / Linux `gdk-pixbuf` 图片解码与缩放）、`shims/winc-version`（读取根目录 `VERSION`）、`shims/winc-{backend,editor,syntax}`。
  - 独立 `acp-tty` 与共享 JSON 设施：`shims/winc-json`（挂载 `winc-config::Json` 并提供 `tinc-app` / `acp-tty` 共用的零分配 `JsonWriter`）与 `shims/winc-core-min`（仅挂载 `winc-core::text::fence`），避免带入完整配置/终端核心依赖链。
- **源码级零拷贝挂载**：
  - **符号链接**（保留原目录 `tests.rs` 子模块解析）：`src/field`、`src/icons`、`src/macos/{accessibility,text_input}`、`src/app/terminal/{locate,tab}.rs` 等；`src/macos/{display_link,pasteboard,text_input}.rs` 为文件级链接。
  - **`#[path]` 挂载**：`src/macos.rs` 挂载上游 `macos/{files,window,tests}.rs`；`src/view.rs` 挂载上游 `view/{shaped,controls,fields}.rs` 与终端渲染核心（`grid.rs`、`powerline.rs`、`cursor.rs`、`images.rs`）；`crates/acp-tty` 零拷贝挂载上游 `winc-preview::markdown`。
  - **最小适配层**：`crates/tinc-app/src/lib.rs` 提供 `winc::WindowProxy` 与 `pub(crate) use winc_theme as theme;`。

---

## 4. 模块布局

### 双入口模型
- `crates/tinc` → `tinc_app::run()`（`crates/tinc-app/src/lib.rs`）：命中控制子命令走 `cli.rs` / `mcp.rs` 无界面退出，否则进入 `shell::run()` 启动多窗口 `winit` 事件循环。

### `crates/tinc-app/src/`
- **多窗口外壳（`shell.rs` & `shell/`）**：
  - `shell.rs`：`TincEvent`、`WindowSlot`、`TincShell` 初始化、后台 `spawn_pty_prewarm`（`Daemon` 与 `Pipe` 统一后台并行）、延迟预热/分线程探测（`tinc-startup-probe` 与 `tinc-agent-probe` 独立并行）、自动更新与 `run()`。
  - `shell/windows.rs`：窗口定位、普通/设置/下拉终端创建与聚焦、`drop_closed` 与统一退出收尾 `prepare_app_exit`。
  - `shell/events.rs`：`ApplicationHandler<TincEvent>` 与菜单命令分发 `handle_menu_command`。
  - `shell/ipc_dispatch.rs`：Unix Socket IPC 路由与窗格定位。
  - `shell/state_sync.rs`：多窗口状态快照落盘；配置/偏好与搜索历史/最近远程主机均以 `TincShell` 为权威，由自带基准快照与 `revision`/`change_seq` 的 `SettingsChange` 事件提交合并（丢弃陈旧/乱序提交；MRU 历史三路合并保留并发新增并传播清空）；`shell/tests.rs` 单元测试。
- **应用状态与业务（`app.rs` & `app/`）**：
  - `app.rs` / `app/init.rs` / `app/ui_state.rs` / `app/clipboard.rs` / `app/appearance.rs` / `app/state.rs`：`TincApp` 核心状态、窗口构造与挂载、装箱状态子结构、剪贴板系统句柄、主题调色板/字体/窗口外观与配置 `adopt_*` 同步、会话持久化；主题与体积守卫测试独立在 `app/palette_tests.rs`。
  - `app/render_loop.rs`：VSync `DisplayLink` 帧合并、光标闪烁 `damage_next_frame` 局部增量重绘、防抖刷盘与定时唤醒。
  - `app/tabs.rs` / `app/layout.rs` / `app/geometry.rs`：多标签与跨窗口移动标签、嵌套分屏树、命中区域计算与统一滚动条自动隐藏/悬停加粗状态机（`ScrollbarUiState`）。
  - `app/terminal.rs` & `app/terminal/` / `app/find.rs`：终端状态、OSC 133/7501、链接定位、单窗格与全局查找。
  - `app/helper.rs` / `app/output.rs`：`PtyTransport`（`Pipe` / `Daemon`）、`DaemonPool` 与崩溃输出录制回放。
  - `app/agent_panel.rs` / `app/inline_agent.rs` / `app/paste.rs` & `app/paste/{ssh_control,ssh_upload}.rs` / `app/remote_collab.rs` / `app/ssh_config.rs` / `app/connect_sources.rs`：Agent 边栏、行内快捷指令、剪贴板与 SSH 上传、远端能力静默探测与文件预览、`~/.ssh/config` 与 Docker/`hc` 按需连接源发现。
  - `app/settings.rs` & `app/settings/{actions,prefs}.rs` & `app/settings/prefs/{agent_probe,persist}.rs` / `app/palette.rs`（统一多模式命令面板与拼音索引）/ `app/popup_menu.rs`（非 macOS 自绘弹出菜单）/ `app/shortcuts.rs` / `app/keyboard.rs` / `app/mouse.rs` / `app/menu_ops.rs` / `app/ipc_ops.rs` / `app/update.rs` & `app/update/{macos,linux,tests}.rs`。
- **视图与平台桥接**：
  - `view.rs` & `view/{terminal,agent_panel,agent_icons,settings,confirm,tooltip,popup_menu}`；所有水平进度条统一复用 `view::draw_progress_bar` / `draw_progress_bar_colored`（支持 `Some(ratio)` 确定进度与 `None` 不确定态滑动加载），设置页操作行统一复用 `view::settings::widgets::draw_settings_row_progress`，并在 `app/render_loop.rs` 的 `has_visible_probe_spinner` 中按可见性驱动不确定态动画帧。
  - `ipc.rs` & `ipc/{server,client,watch}.rs`（复导出 `winc_json::JsonWriter`，短请求线程池与独立单线程 `WatchBroadcaster` 隔离，统一承载 CLI / MCP / `tinc watch` / Linux 单实例唤醒）、`mcp.rs`、`cli.rs`、`worker.rs`（进程级懒启动常驻 worker 封装）、`agent/{mod,command,setup}.rs`、`macos.rs` & `macos/{menus,quick_terminal,quick_look,appearance,announce}.rs`、`linux.rs` & `linux/{chrome,wayland_dnd,wayland_shadow,x11}.rs`、`paths.rs`、`i18n.rs`。

### `crates/tinc-pty/src/`
- `server.rs`：`ServerConfig`、`DaemonServer` 调度与 `run_server` / `run_stdio_pipe` 主循环。
- `server/{conn,session,spawn,tests}.rs`：Unix/stdio 连接层、受管会话与快照、Unix PTY 派生与 Shell 集成注入、集成/单元测试。
- `client.rs`、`protocol.rs`。

### `crates/acp-tty/src/`
- 通用 ACP stdio 协议客户端、三层服务发现与探活、极简交互 TUI、工具/标题折叠格式化、`md-render` 流式 Markdown 渲染器。

---

## 5. 性能与运行时约束

### 渲染热路径（零 I/O、零逐帧堆分配）
- 禁止在 `view::draw` 链路执行磁盘 I/O、子进程调用或全量重算。
- 禁止在 `view::draw` 热路径或逐行/逐格循环中直接 `format!()` 或构造临时 `Vec<String>::join()`；复用 `TincApp.scratch_text`（注意及时释放借用）或小栈缓冲。
- 文本截断使用 `view::fit()` 的 `O(log N)` 二分与单缓冲复用；图标按 `(agent, color, px)` 缓存；Agent 面板条目缓存且对高频 `Frame` 采用 150ms 节流失效 + 5ms 消费时间片预算。
- 无背景动画时设置页复用静帧 `backdrop`；`Page::sections()` 返回静态切片；纯光标闪烁帧通过 `note_blink_rect` + `damage_next_frame` 走局部脏区重绘。

### 内存紧凑度与启动优化
- 冷状态装箱保持 `std::mem::size_of::<TincApp>() <= 4096 B`（由单测 `tinc_app_size_stays_compact` 守卫）；IPC/MCP 序列化统一使用 `ipc::JsonWriter`。
- 首窗创建前 `spawn_pty_prewarm` 在 `worker::run_blocking` 后台并行拉起 `Daemon`（失败就地回退 `Pipe`）或 `Pipe` 传输，主窗经 `PrewarmSlot`（`Condvar` 120ms 有界认领）避免首帧空窗闪现；`tinc-pty --daemon` 仅在合法 `CtrlRequest::Hello` 后置 `had_client = true`，`cleanup_stale_sockets` 与 `connect_or_spawn_with_wake` 共用 `SpawnLockGuard` 串行化以杜绝冷启动探活竞态。自定义主题异步加载，字体列表、本地 Shell、Agent 探活与 `~/.ssh/config` 均按需在首次触达对应入口时后台异步探测，不在启动阶段抢占主线程或拉起多余子进程；多窗口与多标签错峰恢复。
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
  - 维护 `zh-CN` / `en-US` 双语（已随上游移除内置繁体中文）；共用词条复用 `winc-i18n`（同步上游新增 `t!()` 时保持 `shims/winc-i18n/src/messages.rs` 字典序）。
  - Tinc 专属静态文案用 `i18n::tr(zh, en)`，动态双语格式化统一用两参数 `crate::i18n::tr_fmt!(zh, en)`。
- **模块治理**：
  - 单体文件超过 ~1,500–2,000 行时按职责拆分为高内聚子模块，严禁改动指向 `vendor/winc/` 的符号链接；及时清理无调用辅助函数与冗余依赖。
- **必跑验证命令**：
  ```bash
  cargo xtask check-links
  cargo build --offline -p tinc-pty -p tinc -p acp-tty
  cargo clippy --offline -p tinc-pty -p tinc-app -p acp-tty -p xtask -- -D warnings
  cargo test --offline -p tinc-stub-preview -p tinc-pty -p tinc-app -p acp-tty -p xtask
  ```
- **版本升级与发版规范**：
  - 版本号唯一来源为根目录 `VERSION`（由 `shims/winc-version` 编译期读取）。
  - 第 3 位补丁号等于自当前次版本基线提交以来的累计非 merge 提交数（不含本次 `bump version` 提交本身；`0.4.x` 基线为 `de73297` `chore(tinc): bump version to 0.4.0`），通过 `git rev-list --count --no-merges de73297..HEAD` 计算。
  - 升级前须通过上述必跑验证命令，随后以 `chore(tinc): bump version to <ver>` 单独提交 `VERSION`；若需发版，使用附注标签 `git tag -a v<ver> -m "<Release Notes>"`（或 `-F <notes_file>`）写入更新日志并推送 `main` 与 `v<ver>`，触发 `.github/workflows/release-tinc-macos.yml` 与 `.github/workflows/release-tinc-linux.yml`（`.tar.gz` / `.rpm` / `.deb`，`x86_64` + `aarch64`），勿提前手动创建 GitHub Release。
- **Git 提交守则**：
  - 提交前检查 `git status -s` 与 `git -C vendor/winc status -s`，确保 `vendor/winc/` 内部零改动。
  - 仅在用户明确要求时执行本地 `git commit`；未经明确指示绝不执行 `git push`。
