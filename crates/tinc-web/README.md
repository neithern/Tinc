# tinc-web

**`tinc-web`** 是 Tinc 的独立、零 GUI 依赖浏览器远程网关，将 Preact + TypeScript + `@xterm/xterm` 轻量前端（gzip 后约 92 KB）以 `include_bytes!` 内嵌为单个可执行文件，默认监听 `127.0.0.1:7501`。

---

## 两种运行模式

### 1. Headless 后台保活模式（`--mode daemon`）
- 直连或自动拉起本机 `tinc-pty --daemon`（优先 `--tinc-pty` / `$TINC_PTY` / 同目录 / `$PATH`）；
- `tinc-web` 作为单一 `DaemonClient` 在内存中维护多浏览器广播 Hub，支持多设备/多标签同看同控同一会话（不触发 `AlreadyAttached`）；
- 通过 `winc_pty::ansi::FrameAnsiEncoder` 将 `FromHelper::Frame` 与回滚历史编码为标准 ANSI 二进制流，实现刷新网页/断网重连 0 闪烁恢复（含 TUI 备选屏）及 `Credit` 背压合并；
- 自动注入 Shell Integration（OSC 133 命令块 / OSC 7 CWD），优雅退出时经 `ReleaseClient` 移交全部存活会话保活；
- 支持 8 套桌面同源精选主题（同步 Mode 2031 / OSC 配色）、外部环境（SSH/Docker/Herdr 等）与 `Root` 染色、左右分屏、写入锁、OSC 133 命令块抽屉及 `⇧⌘P` / `Ctrl+Shift+P` 命令面板。

### 2. 桌面伴生模式（`--mode bridge`，默认）
- 通过 `tinc-ipc` 连接本机活跃桌面 `$TINC_SOCKET`，不抢占桌面 `tinc-gui` 的 PTY 独占附加权；
- 后台订阅 `{"op":"watch"}` 自动重连，供手机/平板/异地浏览器实时监控所有桌面窗格与 Agent 状态点、读屏、发送指令或对 `Blocked` Agent 一键批准。

---

## 快速开始

### 本机回环（默认免密）
```bash
# Headless 保活模式
cargo build -p tinc-pty && cargo run -p tinc-web -- --mode daemon

# 桌面伴生模式（需先启动 tinc-gui）
cargo run -p tinc-web -- --mode bridge
```
浏览器访问 `http://127.0.0.1:7501/`。

### 局域网 / Tailscale / 手机远程访问
非回环地址默认受安全门禁拦截，需先设置 Argon2id 访问密码（权限 `0600` 保存至 `~/.config/tinc/web.json`）：
```bash
cargo run -p tinc-web -- passwd
cargo run -p tinc-web -- --mode daemon --listen 0.0.0.0:7501
```

### 反向代理（子路径 + HTTPS）
```bash
tinc-web --mode daemon \
  --listen 127.0.0.1:7501 \
  --base-path /tinc \
  --public-origin https://dev.example.com \
  --cookie-secure
```

---

## 安全模型

- **默认回环免密 + 非回环强密码门禁**：未设置密码且未显式 `--allow-insecure-bind` 时拒绝绑定非回环地址。
- **Argon2id + 限速 + 滑动会话**：5 分钟内连续 10 次错误触发 429 限速；会话存内存（8 小时滑动过期、上限 64），Cookie 固定 `HttpOnly; SameSite=Strict`（可选 `Secure`）。
- **全链路跨站防护**：所有写请求（含回环免密模式）与 WebSocket 握手均强制校验 `Origin` 与 `Sec-Fetch-Site`；密码模式下写请求额外要求常量时间校验 `X-CSRF-Token`；WebSocket 升级要求先经 `POST /api/ws-ticket` 签发 60 秒一次性票据。
- **严格响应头**：默认下发 `Content-Security-Policy`、`X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer`。

---

## 构建、打包与测试

```bash
# 1. 构建前端产物（普通 cargo clippy/test 无 web/dist 时由 build.rs 写入占位资产；发版必须先构建）
cd crates/tinc-web/web && npm ci && npm run typecheck && npm run build && cd -

# 2. 校验与测试（含真实 TCP/WebSocket + 模拟桌面 IPC 回环集成测试）
cargo clippy -p tinc-web --all-targets -- -D warnings
cargo test -p tinc-web

# 3. 打包远端 Headless 工具包（tinc-pty + tinc-web，使用 [profile.gateway] panic="unwind"）
cargo xtask remote-pack --with-web

# 4. 进程级 curl 冒烟验证
crates/tinc-web/tests/smoke.sh target/debug/tinc-web
```
