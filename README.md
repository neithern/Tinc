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

**Tinc** is a lightweight, standalone **macOS & Linux** terminal built for **AI Coding Agents** and modern command-line workflows.

Built on the terminal and rendering foundation of [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) (`winc-pty`, `winc-config`, `winc-theme`, `winc-i18n`, `cpui-render`), Tinc strips away heavy editor, LSP, Markdown parser, and plugin subsystems to focus on multi-terminal collaboration, Agent status awareness, programmatic control, and native desktop polish.

> **About the name**: **Tinc** is pronounced like *tink* — the crisp, brief chime of light metal tapping, reflecting a **crisp, snappy, and lightweight** terminal experience.

---

## Key Features

### 1. AI Agent Collaboration Loop
- **Inline Agent Commands**: Press `?` on an empty prompt to open an inline input bar in place (press `??` to pass through, automatically yields to Vi mode `Esc → ?`, or bind a custom shortcut such as `⌘/`) and send one-shot prompts to 10 built-in core Agents (Claude Code, Codex CLI, Antigravity, OpenCode, Copilot CLI, DeepSeek, Qoder, Pi / Pig, Grok Build, Kimi CLI) or custom CLI Agents; supports `Tab` target switching, `↑`/`↓` history, per-pane session continuation (`↩ / +`), and automatic attachment of the last failed command block context.
- **Agent Status Sidebar (`⇧⌘A`)**: Dockable, resizable left sidebar tracking running, awaiting-approval, and completed states across built-in and custom Agents with one-click approval, plus title and screen-heuristic fallback detection for SSH, container, and `herdr-core` panes.
- **Pane Write Protection & Send-to-Agent**: **Pane Write Lock (`⇧⌘L`)** blocks external script/Agent writes while preserving human input; **Send to Agent (`⇧⌘E`)** forwards selections or command blocks with external write flash highlights.
- **Dedicated Agent Settings, Custom Agents & Auto-Discovery**: Centrally configure default Agent, pane continuation, permission modes (Safe / Workspace Write / Allow All), extra CLI args, live command preview, and discovered custom Agents. When an unconfigured local interactive CLI Agent runs in any terminal, Tinc silently introspects its `--help` output in the background (auto-detecting `-p` / `--continue`) and pops up a one-click Toast to register it immediately.

### 2. Built-in MCP Server, Automation CLI & Standalone `acp-tty`
On launch, Tinc creates a user-private local Unix Domain Socket and injects `TERM_PROGRAM=tinc`, `TINC_SOCKET`, `TINC_WINDOW`, and `TINC_PANE` into every terminal:
- **Zero-dependency MCP Server**: `tinc mcp` serves standard stdio JSON-RPC 2.0 with 9 terminal control tools (`tinc mcp --print-config` outputs client snippets).
- **Standalone Headless ACP Bridge & Streaming Markdown Renderer (`acp-tty`)**: Bundled without any GUI dependencies and runnable standalone on any terminal or headless Linux host:
  - **Unified `--cmd` Bridge**: Connect any stdio ACP server via `acp-tty --app <name> --cmd <program> [args...]` (used for built-in DeepSeek), automatically augmenting GUI `PATH` and injecting `tinc mcp` on `session/new` (`--no-tinc-mcp` to disable).
  - **Minimal TUI & Tinc Integration**: Built-in `/new`, `/model`, `/thinking`, `/skills`, `/approve`, `/clear`, `/help`, `/quit` slash commands with inline pickers, native status/approval signaling, and collapsible tool blocks.
  - **Local & Remote Streaming Markdown**: `acp-tty md-render` zero-copy reuses upstream `winc-preview::markdown` to stream box-drawn tables, task lists, GFM alerts, CJK emphasis, and OSC 8 clickable links; both local and remote SSH inline `?` commands render via local `acp-tty`, keeping `tinc-app` free of Markdown parser dependencies.
- **Multi-Agent Hooks & Skill Setup**: `tinc hooks` (one-click local bridge with `tmux` passthrough and `tinc hooks --print-remote | ssh <host> sh` zero-dependency remote install) and `tinc skill` covering all 10 built-in core Agents.

### 3. Modern Terminal UX & Session Keep-Alive
- **Command Blocks**: Sticky command headers for long output, per-block fold/unfold and one-click copy, semantic status gutter bands, and exit code / duration badges.
- **Unified Multi-Mode Command Palette (`⇧⌘P` / `Ctrl+Shift+P`)**: Fuzzy search with Chinese Pinyin support and full-width prefix normalization across commands (`>`), tabs (`@`), launching installed Agents / SSH hosts / local shells (`~` with official Agent icons), global search (`/`), command blocks (`:`), and quick directory jump (no prefix).
- **Fast Navigation & Search**: Per-pane find bar (`⌘F` with `Aa` / `ab` / `.*` and scrollbar ticks), cross-pane global find (`⇧⌘F`), wrapped URL and `path:line:col` `⌘/Ctrl+Click` (including local directories), and keyboard Hint mode (`⇧⌘U`).
- **Inline Images & Clipboard Workflow**: Kitty graphics protocol and iTerm2 inline images (native ImageIO / CoreGraphics on macOS, `gdk-pixbuf` on Linux); pasting screenshots or files (including VS Code Explorer on macOS and Wayland clipboard/DnD on Linux) inserts paths locally or uploads in chunks over OpenSSH `ControlMaster` in SSH / `herdr-core` panes.
- **Island Splits & Tab Bar**: Card-style nested splits (up to 25 panes per tab), hover floating toolbars, adaptive segmented tab bar, cross-window tab moves, and unified tab title priority.
- **Local Keep-Alive, SSH Remote Collab & Herdr Backend**:
  - **Local Keep-Alive (`tinc-pty --daemon`)**: `Off` / `BusyOnly` (default) / `All` policies with kernel `flock` liveness locks, v4 single-frame exit handoff, and startup orphan reconciliation.
  - **SSH Remote Collaboration**: Reuses OpenSSH `ControlMaster` for silent remote `tinc` / `tinc-pty` / `acp-tty` / Agent probing, `COLORTERM=truecolor` forwarding, on-demand remote file preview (≤10 MiB), permission-scoped reverse `$TINC_SOCKET` proxy (`Off` / `ReadAndNotify` / `Full` + per-host trust), and SSH-forwarded remote `tinc-pty --daemon` keep-alive tabs.
  - **Cross-Device Backend (`herdr-core` / `hc`)**: Remote host management and external session attachment alongside local tabs.

### 4. Native macOS & Linux Desktop Experience
- **CPUI High-Refresh Rendering**: Wide characters and Emoji ZWJ sequences, pixel-aligned vector Unicode box-drawing and Powerline glyphs, minimum contrast protection, 4 curated dark + 4 light built-in themes (plus custom JSON themes), `DisplayLink` VSync frame coalescing, and partial cursor-blink redraw (`damage_next_frame`).
- **Native macOS**: Vibrancy backdrop with adjustable opacity, full-screen traffic-light layout, native menu bar and subtitle context menus, global Quick Terminal, in-process Quick Look preview, and Accessibility selection exposure.
- **Native Linux (Wayland & X11)**: Custom top bar with true rounded corners, `wl_subsurface` drop shadows, live GTK/GNOME `button-layout` / theme / font sync, X11 XIM input method, D-Bus single-instance with `xdg-activation-v1`, and custom popup menus.
- **Cross-Platform Polish**: Auto-hiding hover-expanding draggable scrollbars, smooth card transitions, in-app signed updates with progress bar and merged release notes, live `en-US` / `zh-CN` switching, and debounced multi-window session persistence.

---

## CLI & Protocol Reference

### `tinc` CLI Commands
| Command | Description |
| :--- | :--- |
| `tinc ls [--json]` | List all windows, tabs, and pane states |
| `tinc new [--env K=V] [--tag T]` | Open a new tab with optional env vars and semantic tag |
| `tinc split [--tag T]` | Split the target or active pane horizontally or vertically |
| `tinc send [--paste] [--tags t1,t2]` | Send input to target pane(s) (refuses when write-locked) |
| `tinc wait [--tags t1,t2]` | Event-driven wait for pane command completion or status |
| `tinc capture [--last-command] [--ansi]` | Capture recent output or the last OSC 133 command block |
| `tinc preview [--close] <file...>` | In-process macOS Quick Look preview (supports `-` stdin) |
| `tinc mcp [--print-config]` | Run built-in stdio MCP Server or print client config snippet |
| `tinc hooks` / `tinc skill` | Install or print local and remote Agent Hooks & Skill docs |
| `tinc focus` / `close` / `clear` / `zoom` / `rename` / `tag` / `status` | Pane focus, lifecycle, clear, zoom, rename, tag, and status |

### `acp-tty` Standalone Commands
| Command | Description |
| :--- | :--- |
| `acp-tty [--agent <id> \| --cmd <prog> [args]] [--model <m>] [--effort <e>] [--approve] [--no-tinc-mcp] [--once] [--quiet] [prompt]` | Bridge any stdio ACP server into an interactive TUI or one-shot run |
| `acp-tty list [--json] [--probe]` | List local ACP servers with optional parallel capability probing |
| `acp-tty probe [<id> \| --cmd ...]` | Probe a specific ACP server and print negotiated capabilities |
| `acp-tty md-render [--auto \| --force] [--tty]` | Stream-render Markdown from stdin into ANSI + OSC 8 links |

### Semantic Terminal Protocols
| Protocol | Purpose |
| :--- | :--- |
| **OSC 133** | Command block boundaries, CWD, exit code, duration, and foldable output |
| **OSC 7501** | Agent running / approval / done states, top progress bar, and notifications |
| **OSC 7502** | Remote inline Agent streaming Markdown boundaries (rendered via local `acp-tty md-render --tty`) |
| **OSC 1337 / Kitty** | Inline image rendering (PNG / JPEG / GIF / WebP / BMP / HEIC) |

---

## Repository Layout

Tinc uses an **independent main repository + read-only upstream submodule** layout with **zero modifications** to `vendor/winc/`:

```text
Tinc/
├── Cargo.toml                  # Standalone workspace (excludes vendor/winc)
├── VERSION                     # Single source of truth for Tinc version
├── crates/
│   ├── tinc/                   # Binary entry point (GUI + CLI + MCP)
│   ├── tinc-app/               # Core desktop app (zero Markdown parser dependencies)
│   ├── tinc-pty/               # Headless PTY helper, --daemon keep-alive & OSC 7502 filter
│   └── acp-tty/                # Headless universal ACP bridge & streaming Markdown renderer
├── shims/                      # Lightweight replacements & zero-copy wrappers for winc-*
│   ├── winc-config/            # Zero-copy wrapper over upstream winc-config
│   ├── winc-theme/             # Zero-copy wrapper over upstream winc-theme
│   ├── winc-i18n/              # Static sorted message table (no Fluent runtime)
│   ├── winc-preview/           # Lightweight image decode/resize (ImageIO / gdk-pixbuf)
│   ├── winc-version/           # Reads root VERSION
│   ├── winc-backend/           # Local-only path stub
│   ├── winc-editor/            # Lightweight search & line/col anchor stub
│   ├── winc-syntax/            # Theme token stub
│   ├── winc-json/              # Minimal zero-copy winc-config Json wrapper for acp-tty
│   └── winc-core-min/          # Minimal zero-copy winc-core fence wrapper for acp-tty
├── xtask/                      # macOS .app/.dmg, Linux install/uninstall & headless remote-pack
└── vendor/
    └── winc/                   # Git Submodule -> DEEIX-AI/Winc (dev)
```

---

## Building & Development

### Clone
```bash
git clone --recursive https://github.com/neithern/Tinc.git
cd Tinc
```
If cloned without `--recursive`:
```bash
git submodule update --init --recursive
```

### Check & Test
```bash
# Verify upstream symlink mounts
cargo xtask check-links

# Build & lint
cargo build --offline -p tinc-pty -p tinc -p acp-tty
cargo clippy --offline -p tinc-pty -p tinc-app -p acp-tty -p xtask -- -D warnings

# Run unit tests
cargo test --offline -p tinc-stub-preview -p tinc-pty -p tinc-app -p acp-tty -p xtask

# Regenerate rasterized Agent icon data after editing crates/tinc-app/assets/agents/*.svg
cargo xtask agent-icons
```

### Packaging & Installation

**macOS (`.app` / `.dmg`)**:
```bash
# Build and sign Tinc.app (output: target/release/bundle-tinc/Tinc.app)
cargo xtask tinc-app

# Build DMG disk image
cargo xtask tinc-dmg
```

**Linux (local install / uninstall)**:
```bash
# Install to ~/.local (binary, .desktop & icon); pass --system for /usr/local
cargo xtask linux-install

# Uninstall
cargo xtask linux-uninstall
```
> Prebuilt Linux `x86_64` and `aarch64` `.tar.gz`, `.rpm`, and `.deb` packages are published on GitHub Releases.

**Headless Remote Toolkit (for non-GUI servers)**:
```bash
# Package headless tinc-pty + acp-tty into dist/tinc-remote-<os>-<arch>.tar.gz
cargo xtask remote-pack
```

### Sync Upstream Winc
```bash
git submodule update --remote vendor/winc
cargo xtask check-links
cargo build --offline -p tinc-pty -p tinc -p acp-tty
cargo test --offline -p tinc-stub-preview -p tinc-pty -p tinc-app -p acp-tty -p xtask
```

---

## License

Licensed under [GPL-3.0-or-later](LICENSE).
