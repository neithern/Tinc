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

---

## Key Features

### AI Agent Collaboration
- **Inline Agent Commands (`?`)**: Press `?` on an empty prompt (or your custom shortcut) to send one-shot prompts in place to 10 built-in Agents (Claude Code, Codex, Antigravity, OpenCode, Copilot, DeepSeek, Qoder, Pi / Pig, Grok Build, Kimi) or custom CLI Agents, with `Tab` switching, per-pane session continuation, and automatic context from the last failed command.
- **Auto-Discovery & Custom Agents**: Run any unconfigured local interactive CLI Agent and Tinc automatically detects its capabilities in the background and offers a one-click Toast to add it.
- **Agent Status Sidebar (`⇧⌘A`)**: Track running, awaiting-approval, and completed Agents across local, SSH, Docker, and Herdr panes with one-click approval, **Pane Write Lock (`⇧⌘L`)**, and **Send to Agent (`⇧⌘E`)**.
- **Built-in MCP Server, CLI & `acp-tty`**: Expose 9 terminal tools via `tinc mcp`, automate panes via `tinc` CLI, set up Agent Hooks/Skills via `tinc hooks` / `tinc skill`, and bridge any stdio ACP server or stream-render Markdown with the standalone `acp-tty` utility.

### Modern Terminal & Session Keep-Alive
- **Command Blocks & Navigation**: Sticky headers for long output, foldable/copyable command blocks, per-pane (`⌘F`) & global (`⇧⌘F`) find, `⌘/Ctrl+Click` file/URL jump, and keyboard Hint mode (`⇧⌘U`).
- **Unified Command Palette (`⇧⌘P` / `Ctrl+Shift+P`)**: Fuzzy search (with Chinese Pinyin support) across commands (`>`), tabs (`@`), quick connect to Agents / SSH / Docker / Herdr / local shells (`~`), global search (`/`), command blocks (`:`), and directory jump.
- **Local Background Keep-Alive**: Built-in daemon with `Off`, `BusyOnly` (default — keeps running commands & Agents alive across window close/restart), and `All` modes.
- **SSH Remote Enhancements**: Automatic remote probing, remote file preview (`⌘/Ctrl+Click`, ≤10 MiB), clipboard screenshot/file auto-upload over SSH, and streaming Markdown when `acp-tty` is installed on the remote host.
- **Distinct Tab Tinting**: Tabs running external environments (SSH, Docker, Herdr, Podman, kubectl, etc.) automatically receive a soft, deterministic color tint and environment tooltip — and return to normal as soon as you exit back to your local shell.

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
| `tinc hooks` / `tinc skill` | Install or print local & remote Agent Hooks / Skills |
| `tinc focus` / `close` / `clear` / `zoom` / `rename` / `tag` / `status` | Pane focus, lifecycle, layout, and metadata control |

### `acp-tty` Standalone Utility
| Command | Description |
| :--- | :--- |
| `acp-tty [--agent <id> \| --cmd <prog> [args]] [prompt]` | Bridge any stdio ACP server into an interactive TUI or one-shot run |
| `acp-tty list [--json] [--probe]` | List local ACP servers with optional capability probing |
| `acp-tty probe [<id> \| --cmd ...]` | Probe a specific ACP server |
| `acp-tty md-render [--auto \| --force] [--tty]` | Stream-render Markdown from stdin into ANSI + OSC 8 links |

### Semantic Terminal Protocols
| Protocol | Purpose |
| :--- | :--- |
| **OSC 133** | Command blocks, CWD, exit code, duration, and folding |
| **OSC 7501** | Agent running / approval / done status, progress bar, and notifications |
| **OSC 1337 / Kitty** | Inline images (PNG / JPEG / GIF / WebP / BMP / HEIC) |

---

## Building & Development

> For repository layout, upstream `vendor/winc` boundaries, and architecture guidelines, see [AGENTS.md](./AGENTS.md).

### Clone & Build
```bash
git clone --recursive https://github.com/neithern/Tinc.git
cd Tinc

cargo xtask check-links
cargo build --offline -p tinc-pty -p tinc -p acp-tty
cargo test --offline -p tinc-stub-preview -p tinc-pty -p tinc-app -p acp-tty -p xtask
```

### Packaging
- **macOS**: `cargo xtask tinc-app` (`.app`) / `cargo xtask tinc-dmg` (`.dmg`)
- **Linux**: `cargo xtask linux-install` (`~/.local`, add `--system` for `/usr/local`) / `cargo xtask linux-uninstall` — prebuilt `.tar.gz`, `.rpm`, and `.deb` packages (`x86_64` & `aarch64`) are also available on [GitHub Releases](https://github.com/neithern/Tinc/releases)
- **Headless Remote Toolkit**: `cargo xtask remote-pack` (packages `tinc-pty` + `acp-tty` for Linux/macOS servers)

---

## License

Licensed under [GPL-3.0-or-later](LICENSE).
