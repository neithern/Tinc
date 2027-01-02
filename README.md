<p align="center">
  <img src="./crates/tinc-app/assets/icon.svg" alt="Tinc" width="128" />
</p>

<h1 align="center">Tinc</h1>

<p align="center">
  A lightweight, Agent-First standalone terminal for macOS &amp; Linux.
</p>

<p align="center">
  English | <a href="./README.zh-CN.md">简体中文</a>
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

## Overview

**Tinc** is a fast, lightweight standalone terminal for **macOS & Linux**, built on the terminal and rendering engine of [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) and designed around **AI Coding Agents** and modern command-line workflows.

> **About the name**: **Tinc** is pronounced like *tink* — the crisp, brief chime of light metal tapping, reflecting a **crisp, snappy, and lightweight** terminal experience.

Tinc is built on the terminal and rendering engine of [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc). Relevant upstream sources are maintained in-tree under `crates/winc-*` and `crates/tinc-app/src/`, trimmed and modified for Tinc's standalone terminal scope (without Winc's editor, LSP, Markdown, or plugin modules). See [`upstream/winc.toml`](./upstream/winc.toml) for the tracked revision and path mappings, and [AGENTS.md](./AGENTS.md) for the maintenance workflow.

---

## Key Features

### AI Agent Collaboration
- **Inline Agent Commands (`?`)**: Press `?` on an empty prompt (or your custom shortcut) to send one-shot prompts in place to 9 built-in Agents (Claude Code, Codex, Antigravity, OpenCode, Copilot, Qoder, Pi / Pig, Grok Build, Kimi) or custom CLI Agents, with `Tab` switching, per-pane session continuation, and automatic context from the last failed command.
- **Auto-Discovery & Custom Agents**: Automatically discovers unconfigured CLI Agents in the background by **OSC 7501** by default (configurable in Settings as Off / OSC 7501), probes their parameters, and offers a one-click Toast to add them. Custom Agents display rich-color monogram badges on tabs and in the sidebar just like built-in Agents.
- **Agent Status Sidebar (`⇧⌘A`)**: Single-row view tracking Agents across local, SSH, Docker, and Herdr panes (clean Logo + title + unified 7px status dot + bottom progress bar; idle Agents show no busy dot), with one-click approval, **Pane Write Lock (`⇧⌘L`)**, and **Send to Agent (`⇧⌘E`)**.
- **Built-in MCP Server & CLI**: Expose 9 terminal tools via `tinc mcp`, automate panes via `tinc` CLI, and install Agent Skills via `tinc skill`.

### Modern Terminal & Session Keep-Alive
- **Command Blocks & Navigation**: Sticky headers for long output, foldable/copyable command blocks, per-pane (`⌘F`) & global (`⇧⌘F`) find, `⌘/Ctrl+Click` file/URL jump, and keyboard Hint mode (`⇧⌘U`).
- **Unified Command Palette (`⇧⌘P` / `Ctrl+Shift+P`)**: Fuzzy search (with Chinese Pinyin support) across commands (`>`), tabs (`@`), quick connect to Agents / SSH / Docker / Herdr / local shells (`~`), global search (`/`), command blocks (`:`), and directory jump.
- **Local Background Keep-Alive**: Built-in daemon with `"Off"`, `"Active Only"` (default — keeps unexited running tasks, Agent sessions even when idle, and remote/container/Root sessions alive across close/restart), and `"All"` policies, labeled `"Keep-Alive"` in tab tooltips and floating pane previews.
- **SSH Remote Enhancements**: Automatic remote probing, remote file preview (`⌘/Ctrl+Click`, ≤10 MiB), clipboard screenshot/file auto-upload over SSH, and in-process streaming Markdown rendering in the local `tinc-pty` (OSC 7502).
- **Environment & Root Highlighting**: Sessions running SSH, Docker, Herdr, Podman, kubectl, etc. receive a deterministic tab tint and matching 1px rounded pane border; local `sudo` / `su` sessions highlight `"Root"` in the theme danger color. Idle external prompts never show spurious busy dots and revert automatically on exit.
- **Headless Service & Browser Remote Gateway (`tinc serve` / `tinc-web`)**: Optional single-binary headless runtime and web gateway (`crates/tinc-web`, default port `7501`) with embedded Preact + `xterm.js` UI. In **Headless Keep-Alive mode (`tinc serve` / `--mode daemon`)**, it connects to `tinc-pty --daemon` v6 with multi-client concurrent subscription (sharing native incremental binary streams alongside desktop `tinc-gui` with desktop window size priority), hosts a built-in `$TINC_SOCKET` IPC server (bringing full `tinc` CLI, all 9 `tinc mcp` tools, and `tinc watch` to headless servers with desktop-priority/headless-fallback pointer management and optional `--no-web` headless-only mode), and delivers 8 desktop-aligned themes, split panes, OSC 133 command blocks, and write lock; **Desktop Companion mode (`tinc web --mode bridge`)** also remains available over `$TINC_SOCKET`. Protected by loopback-only passwordless defaults, Argon2id auth, HttpOnly Cookie + CSRF, `Origin`/`Sec-Fetch-Site` guards, single-use WS tickets, and `--base-path` reverse-proxy prefixes. See [`crates/tinc-web/README.md`](./crates/tinc-web/README.md).

### Native macOS & Linux Desktop
- **High-Refresh Rendering**: Crisp CJK & Emoji rendering, vector box-drawing/Powerline glyphs, 4 dark + 4 light built-in themes (plus custom JSON themes), and adjustable window translucency.
- **Native Integration**: Vibrancy, Quick Terminal, and Quick Look on macOS; Wayland & X11 desktop integration with GTK/GNOME theme/layout sync on Linux; in-app updates and live `en-US` / `zh-CN` switching.

---

## Working with Docker & Herdr-Core (`hc`)

Tinc connects to **Docker containers** and **[Herdr-Core](https://herdr.dev/core/) (`hc`)** with **zero configuration and zero cold-start overhead** — external targets are discovered in the background only when you open the top-bar **Connect** menu or the Command Palette **`~`** mode.

### Docker Containers
Works out of the box with Docker Desktop, OrbStack, Rancher Desktop, or Linux Docker Engine:

1. Start your Docker containers as usual.
2. Click **Connect → Docker** in the top bar, or press `⇧⌘P` / `Ctrl+Shift+P` and type `~` to fuzzy-search running containers.
3. Select a container to open an interactive login shell (`zsh`, falling back to `bash` / `sh`) in a new tab.

- Docker tabs are softly tinted and show **`Docker`** in the tab tooltip.
- AI Agents running inside containers are still recognized by the Agent sidebar.

### Herdr-Core (`hc`)
[Herdr-Core](https://herdr.dev/core/) (`hc`) is an open-source headless terminal runtime that keeps programs and coding agents alive across restarts and remote machines. Pairing it with Tinc gives you cross-device persistent sessions and remote machine orchestration inside Tinc's native UI.

**1. Install `herdr-core` (official script):**
```bash
curl -fsSL https://releases.herdr.dev/core/install.sh | sh
```
Optionally register remote SSH machines in `hc`:
```bash
hc machine add user@host
```

**2. Use directly from Tinc:**
Once `hc` is installed, **Connect → Herdr** and Command Palette **`~`** automatically show:
- **New Herdr Terminal**: Creates a new managed `hc` session and attaches immediately.
- **Live Terminals**: Lists running `hc` terminals (`hc ls`) and attaches with scrollback history (`Ctrl+\` detaches while keeping the session running in the background).
- **Remote Machines**: Lists configured `hc` machines (`hc machine ls`) and starts an attached terminal directly on the target machine.

> **Tip**: Tabs attached to `hc` are softly tinted and labeled **`Herdr`** in the tooltip, and Agents running inside `hc` sessions are tracked by the Agent sidebar automatically.

---

## CLI & Protocols

### `tinc` CLI
| Command | Description |
| :--- | :--- |
| `tinc ls [--json]` | List all windows, tabs, and pane states |
| `tinc new [--env K=V] [--tag T]` | Open a new tab with optional env vars and tag |
| `tinc split [--tag T]` | Split the target or active pane |
| `tinc send [--paste] [--tags t1,t2]` | Send input to target pane(s) (respects write lock) |
| `tinc wait [--tags t1,t2]` | Wait for pane command completion or status change |
| `tinc watch [--pane <id> \| --tag <t>]` | Stream live terminal & Agent semantic events as NDJSON |
| `tinc capture [--last-command] [--ansi]` | Capture recent output or the last command block |
| `tinc preview [--close] <file...>` | Quick Look preview on macOS (supports `-` stdin) |
| `tinc mcp [--print-config]` | Run built-in stdio MCP Server or print client config |
| `tinc skill` | Install or print Agent Skills |
| `tinc serve [--no-web] [--ipc-socket <p>] [--listen <addr>]` | Start headless keep-alive service (`daemon` mode + `$TINC_SOCKET` IPC, with optional Web UI) |
| `tinc web [--mode bridge\|daemon] [--listen <addr>] \| passwd` | Launch the browser remote gateway (default `127.0.0.1:7501`) or configure its password |
| `tinc focus` / `close` / `clear` / `zoom` / `rename` / `tag` / `status` | Pane focus, lifecycle, layout, and metadata control |

### Semantic Terminal Protocols
| Protocol | Purpose |
| :--- | :--- |
| **OSC 133** | Command blocks, CWD, exit code, duration, and folding |
| **OSC 7501** | Agent running / approval / done status, progress bar, and notifications |
| **OSC 1337 / Kitty** | Inline images (PNG / JPEG / GIF / WebP / BMP / HEIC) |
| **OSC 10/11/12/4 · Mode 2031 · `COLORFGBG`** | Terminal color queries, live light/dark theme reports (`CSI ? 996/997 n`), and startup env hint |

---

## Building & Development

> For repository layout, upstream Winc tracking, and architecture guidelines, see [AGENTS.md](./AGENTS.md).

### Clone & Build

> `tinc` is the lightweight CLI (`crates/tinc-cli`); `tinc-gui` (`crates/tinc-gui`) hosts the desktop UI and all GUI dependencies.

```bash
git clone https://github.com/neithern/Tinc.git
cd Tinc

cargo xtask check-links
cargo build -p tinc-cli -p tinc-gui -p tinc-pty
cargo test -p tinc-stub-preview -p tinc-support -p tinc-ipc -p tinc-cli -p tinc-md -p tinc-pty -p tinc-app -p xtask
```

### Packaging
- **macOS**: `cargo xtask tinc-app` (`.app`) / `cargo xtask tinc-dmg` (`.dmg`)
- **Linux**: `cargo xtask linux-install` (`~/.local`, add `--system` for `/usr/local`) / `cargo xtask linux-uninstall` — prebuilt `.tar.gz`, `.rpm`, and `.deb` packages (`x86_64` & `aarch64`) are also available on [GitHub Releases](https://github.com/neithern/Tinc/releases)
- **Headless Remote Toolkit**: `cargo xtask remote-pack` (packages `tinc-pty` for Linux/macOS servers; add `--with-web` to build and bundle `tinc-web` using `--profile gateway`)

---

## License

Licensed under [GPL-3.0-or-later](LICENSE).
